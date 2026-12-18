//! proc_mig — the x86_64 `port::proc_mig::ProcMigHooks` backend
//! (ADR-008 Rev 2).
//!
//! Dirty tracking is the hardware PTE Dirty bit (`PTE_D`, bit 6): the
//! CPU sets it on the first store through a present, writable user PTE.
//! Arming clears the bit on every mapped writable user page; a harvest
//! atomically test-and-clears it and, before returning, completes a
//! synchronous `port::smp` TLB shootdown — a remote CPU that still
//! cached a writable `D=1` translation would otherwise mutates a page
//! without re-setting the in-memory bit, and the next pass would miss
//! it.  The `RFMEM` freeze parks the whole family at a scheduler
//! boundary (the per-proc `frozen` cell), and the snapshot capture
//! borrows each parked thread's saved `Ureg`/FPU image.
//!
//! Raw page-table and kstack accesses live behind [`leaf_at`] and the
//! `unsafe` blocks in [`capture_member_thread`] / [`plant_thread_frame`],
//! each with its `// SAFETY:` comment and its `UNSAFE-AUDIT.md` row.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use port::Result;
use port::attach::{AttachedSeg, MAX_ATTACHED, round_down_page, round_up_page};
use port::dat::{
    Chan, DEV_CONS, DEV_DUP, DEV_ENV, DEV_MNT, DEV_PIPE, DEV_ROOT, QTDIR,
};
use port::devenv::EnvGroup;
use port::fdgrp::FdGroup;
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, VirtRange};
use port::migration_wire::{
    DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFNOLEGACY,
    SEG_FLAG_EXEC, SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord,
    VolatilityClass, validate_dirty_segment_set,
};
use port::pgrp::{MountRecordKind, Pgrp};
use port::proc_mig::{
    AeadStageRecord, FD_FLAG_CEXEC, FD_FLAG_RCLOSE, FD_FLAG_SHARED_FGRP, FD_FLAG_UNTRUSTED_WIRE,
    MigSegmentsLayout, NON_MIGRATABLE, NS_FLAG_KIND_MASK, NS_FLAG_KIND_SHIFT, NS_FLAG_KNOWN_MASK,
    NS_FLAG_MCACHE, NS_FLAG_MCREATE, NS_FLAG_MESH_SOFT, NS_FLAG_ORDER_MASK, NsMountEntry,
    ProcDirtyData, ProcMigHooks, ProcSnapData, ProcSnapThread, SNAP_NOT_FROZEN, SnapFdAux,
    SnapPipeState, SnapProcExt, THREAD_FLAG_HAS_NOTIFY_HANDLER, THREAD_FLAG_NOTIFIED,
    THREAD_FLAG_RFSTACK, TOS_PAGE_BYTES, ThreadExtMeta,
};

use crate::dat::Ureg;
use crate::exec::USTACKTOP;
use crate::fpu::FpState;
use crate::proc::{
    ERRMAX, MAX_FDS, MappingRecord, NOTE_QUEUE_CAP, PROC_TABLE, PTE_D, PTE_P, PTE_USER_DATA,
    PTE_USER_TEXT, Proc, ProcState, SegKind, Segments,
};

/// The leaf's writable bit (the `PTE_RW` in `proc.rs`).
const PTE_WRITABLE: u64 = 1 << 1;

/// The frozen markers in [`Proc::frozen`](crate::proc::Proc::frozen).
pub const FROZEN_NONE: u8 = 0;
/// Parked by `trackdirty freeze`; `thaw` must make it runnable again.
pub const FROZEN_PARKED: u8 = 1;
/// Already blocked when frozen; `thaw` wakes it too (a wake that landed
/// while frozen was swallowed by `wake_locked`).
pub const FROZEN_IDLE: u8 = 2;
/// Running when frozen; the preemption path parks it (release step).
pub const FROZEN_REQUESTED: u8 = 3;

/// The `Ureg` + FPU bytes a snapshot carries per thread.
const UREG_BYTES: usize = core::mem::size_of::<Ureg>();
const FPU_BYTES: usize = core::mem::size_of::<FpState>();

/// Serializes migration-container mutation hooks so an unlocked frame
/// allocation or mapping-log insert never races container teardown.
static MIG_MUTATE: Lock<()> = Lock::new("proc-mig-mutate", ());

/// One sealed page staged for lazy `#PF` decryption in a container.
pub struct StagedAeadPage {
    pub record: AeadStageRecord,
    pub frame_pa: u64,
}

/// Per-container sealed-page table keyed by virtual page index (`vaddr >> 12`).
pub struct AeadStageTable {
    slots: BTreeMap<u64, StagedAeadPage>,
}

impl AeadStageTable {
    pub const fn new() -> Self {
        Self { slots: BTreeMap::new() }
    }

    fn stage(&mut self, page: StagedAeadPage) -> Option<u64> {
        let vpage = page.record.vpage;
        self.slots.insert(vpage, page).map(|old| old.frame_pa)
    }

    fn take(&mut self, vpage: u64) -> Option<StagedAeadPage> {
        self.slots.remove(&vpage)
    }

    fn drain_all(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.slots).into_values().map(|p| p.frame_pa).collect()
    }
}

impl Default for AeadStageTable {
    fn default() -> Self {
        Self::new()
    }
}

const QUIESCE_DEADLINE_TICKS: u64 = 500;
const QUIESCE_SPINS: u64 = 200_000;
const ERR_BLOCKED: &str = "proc_mig: thread blocked in non-quiesceable kernel syscall";

/// Strict W^X leaf flags from a `DirtySegmentDesc`: Text (R|X) is never
/// writable and non-executable; writable data is always NX.
fn leaf_for_dirty_flags(seg_flags: u16) -> Result<u64> {
    if seg_flags & SEG_FLAG_WRITE != 0 && seg_flags & SEG_FLAG_EXEC != 0 {
        return Err("proc_mig: W^X violation in segment table");
    }
    if seg_flags & SEG_FLAG_READ == 0 {
        return Err("proc_mig: segment missing read permission");
    }
    if seg_flags & SEG_FLAG_EXEC != 0 {
        Ok(PTE_USER_TEXT)
    } else if seg_flags & SEG_FLAG_WRITE != 0 {
        Ok(PTE_USER_DATA)
    } else {
        Ok(PTE_USER_DATA & !(1 << 1))
    }
}

fn desc_at_pages(descs: &[DirtySegmentDesc], vpage: u64) -> Option<&DirtySegmentDesc> {
    descs.iter().find(|seg| vpage >= seg.base_page && vpage - seg.base_page < seg.page_count)
}

fn kind_for_desc(segments: &Segments, va: usize, seg_flags: u16) -> SegKind {
    if seg_flags & SEG_FLAG_EXEC != 0 {
        return SegKind::Text;
    }
    if seg_flags & SEG_FLAG_WRITE == 0 {
        return SegKind::Rodata;
    }
    match segments.classify(va) {
        Some(kind @ (SegKind::Data | SegKind::Bss | SegKind::Stack | SegKind::Tos
        | SegKind::Attached | SegKind::AttachedReadOnly)) => kind,
        _ => SegKind::Data,
    }
}

fn zeroize_and_free_page(pa: u64) {
    if pa == 0 {
        return;
    }
    // SAFETY: `pa` names a live owned 4 KiB frame removed from every table,
    // log and stage; write_bytes zeros exactly that one page.
    unsafe { core::ptr::write_bytes(crate::proc::phys_ptr_mut(pa), 0, PAGE_SIZE_4K) };
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
    crate::proc::free_phys_page(pa);
}

fn write_frame(pa: u64, page: &[u8]) {
    // SAFETY: `pa` is a freshly allocated owned 4 KiB frame and `page` is
    // exactly one 4 KiB page (callers validate the length).
    let dst = unsafe { core::slice::from_raw_parts_mut(crate::proc::phys_ptr_mut(pa), PAGE_SIZE_4K) };
    dst.copy_from_slice(page);
}

fn read_frame_into(pa: u64, dst: &mut [u8]) {
    // SAFETY: `pa` names a resident 4 KiB frame; the caller reads exactly
    // one page through the kernel alias under the frozen-proc/no-evict
    // discipline (or a container's owned frame).
    let src = unsafe { core::slice::from_raw_parts(crate::proc::phys_ptr(pa), PAGE_SIZE_4K) };
    dst.copy_from_slice(src);
}

fn decrypt_staged_frame(frame_pa: u64, rec: &AeadStageRecord, hot_line: usize) -> Result<()> {
    let mut plain = [0u8; PAGE_SIZE_4K];
    read_frame_into(frame_pa, &mut plain);
    let ok = crate::aead_fault::decrypt_mig_page(
        frame_pa,
        &mut plain,
        rec.session_id,
        rec.key_gen,
        rec.seq_nonce,
        rec.pkt_page_idx,
        hot_line,
    );
    plain.fill(0);
    if ok { Ok(()) } else { Err("proc_mig: staged page decrypt failed") }
}

fn build_segments_from_layout(layout: &MigSegmentsLayout) -> Result<Segments> {
    layout.validate()?;
    validate_dirty_segment_set(&layout.segments)
        .map_err(|_| "proc_mig: invalid dirty segment table")?;
    let limit = USTACKTOP as u64;
    for (start, end) in [layout.heap, layout.stack, layout.tos] {
        if end > limit || start > end {
            return Err("proc_mig: segments bounds exceed USTACKTOP");
        }
    }
    if !layout.segments.is_empty() && layout.entry >= limit {
        return Err("proc_mig: image entry exceeds USTACKTOP");
    }
    let exclusions: Vec<(u64, u64)> = [layout.stack, layout.tos]
        .into_iter()
        .filter(|(s, e)| e > s)
        .map(|(s, e)| {
            ((round_down_page(s as usize) >> 12) as u64, (round_up_page(e as usize) >> 12) as u64)
        })
        .collect();
    let has_exec = layout.segments.iter().any(|seg| seg.seg_flags & SEG_FLAG_EXEC != 0);
    let mut image_segs = Vec::new();
    let mut attached: Vec<AttachedSeg> = Vec::new();
    for seg in &layout.segments {
        let flags = seg.seg_flags;
        let _ = leaf_for_dirty_flags(flags)?;
        let start = seg.base_page;
        let end = seg
            .base_page
            .checked_add(seg.page_count)
            .ok_or("proc_mig: segment page range overflow")?;
        let end_bytes = end.checked_shl(12).ok_or("proc_mig: segment exceeds user space")?;
        if end_bytes > limit || seg.base_page.checked_shl(12).is_none() {
            return Err("proc_mig: segment exceeds USTACKTOP");
        }
        let mut pieces = vec![(start, end)];
        for &(ex_start, ex_end) in &exclusions {
            let mut next = Vec::new();
            for (s, e) in pieces {
                if ex_end <= s || ex_start >= e {
                    next.push((s, e));
                } else {
                    if s < ex_start {
                        next.push((s, ex_start));
                    }
                    if ex_end < e {
                        next.push((ex_end, e));
                    }
                }
            }
            pieces = next;
        }
        for (s, e) in pieces {
            if e <= s {
                continue;
            }
            let va = (s as usize) << 12;
            let mem_len = ((e - s) as usize) << 12;
            let exec = flags & SEG_FLAG_EXEC != 0;
            let write = flags & SEG_FLAG_WRITE != 0;
            if !has_exec || (write && !exec && va >= port::image::PRIVATE_KEY_LIMIT) {
                if attached.len() >= MAX_ATTACHED {
                    return Err("proc_mig: too many attached segments");
                }
                attached.push(AttachedSeg {
                    base: va,
                    top: va.saturating_add(mem_len),
                    shared: flags & SEG_FLAG_SHARED != 0,
                    ronly: !write,
                    cexec: false,
                    segment: None,
                });
            } else {
                image_segs.push(port::image::ImageSeg {
                    va,
                    mem_len,
                    file_off: 0,
                    file_len: 0,
                    exec,
                    write: write && !exec,
                });
            }
        }
    }
    let image = if image_segs.is_empty() {
        port::image::Image::empty()
    } else {
        port::image::Image::new(&image_segs, layout.entry as usize, 0, USTACKTOP)
            .map_err(|_| "proc_mig: invalid segments layout")?
    };
    Ok(Segments {
        image,
        heap: VirtRange::with_end(layout.heap.0 as usize, layout.heap.1 as usize),
        stack: VirtRange::with_end(layout.stack.0 as usize, layout.stack.1 as usize),
        tos: VirtRange::with_end(layout.tos.0 as usize, layout.tos.1 as usize),
        attached,
    })
}

/// Lazy `#PF` resolution for a migration-staged sealed page. `None` when
/// `fault_va` has no staged entry.
pub(crate) fn mig_aead_fault(proc: &mut Proc, fault_va: usize) -> Option<Result<()>> {
    let page_va = fault_va & !(PAGE_SIZE_4K - 1);
    let vpage = (page_va >> 12) as u64;
    let stage = proc.mig_aead_stage.as_ref().map(Arc::clone)?;
    let slot = {
        let node = LockNode::new();
        stage.lock(&node).take(vpage)
    }?;
    let Some(segments) = proc.segments.as_ref() else {
        zeroize_and_free_page(slot.frame_pa);
        return Some(Err("proc_mig: staged page has no segments"));
    };
    let descs = build_segment_descs(Some(segments));
    let Some(desc) = desc_at_pages(&descs, vpage) else {
        zeroize_and_free_page(slot.frame_pa);
        return Some(Err("proc_mig: staged page outside segments"));
    };
    let leaf = match leaf_for_dirty_flags(desc.seg_flags) {
        Ok(leaf) => leaf,
        Err(e) => {
            zeroize_and_free_page(slot.frame_pa);
            return Some(Err(e));
        }
    };
    let kind = kind_for_desc(segments, page_va, desc.seg_flags);
    let hot_line = ((fault_va & (PAGE_SIZE_4K - 1)) >> 6).min(63);
    if let Err(e) = decrypt_staged_frame(slot.frame_pa, &slot.record, hot_line) {
        zeroize_and_free_page(slot.frame_pa);
        return Some(Err(e));
    }
    if let Err(reason) = crate::proc::fault::map_user_leaf(proc, page_va, slot.frame_pa, leaf) {
        zeroize_and_free_page(slot.frame_pa);
        return Some(Err(reason));
    }
    if let Err(reason) =
        crate::proc::fault::record_mapping(proc, page_va, slot.frame_pa, kind)
    {
        crate::proc::pml4_unmap_user(proc.pml4_pa, page_va);
        zeroize_and_free_page(slot.frame_pa);
        return Some(Err(reason));
    }
    Some(Ok(()))
}

/// The arch-side hooks registered once at boot.
pub struct Hooks;

/// Register the migration hooks (`#p` `dirtylog`/`freeze`/`thaw` and the
/// `dirty`/`snap` files).  Called once from the exec prologue.
pub fn register() {
    port::proc_mig::set_hooks(&HOOKS);
    port::println!("proc_mig: hooks registered");
}

static HOOKS: Hooks = Hooks;

// ---------------------------------------------------------------------------
// PTE dirty harvesting
// ---------------------------------------------------------------------------

/// The atomic leaf word for `va` in `proc`'s PML4 and the mapped page
/// size (`4 KiB` or `2 MiB`).
fn leaf_at(proc: &Proc, va: usize) -> Option<(&AtomicU64, usize)> {
    let (slot, size) = crate::proc::pml4_leaf_slot_with_size(proc.pml4_pa, va)?;
    // SAFETY: `slot` is the 8-byte, 8-byte-aligned leaf entry inside a
    // page table the walk reached through `proc.pml4_pa`; the proc table
    // lock the caller holds keeps the table and the record live, and the
    // entry is only ever updated atomically (hardware walker included),
    // so viewing it as an `AtomicU64` is the same word with atomic
    // access.  Audited in UNSAFE-AUDIT.md.
    let word = unsafe { &*(slot as *const AtomicU64) };
    Some((word, size))
}

/// The leaf operations the walk needs; production is [`PteLeaves`], the
/// host tests use a mock table with the same bit discipline.
trait DirtyLeaves {
    fn leaf(&self, va: usize) -> Option<(u64, usize)>;
    /// Clear the dirty bit; whether it was set (and so whether the
    /// caller owes a shootdown).
    fn clear_dirty(&self, va: usize, size: usize) -> bool;
}

struct PteLeaves<'a> {
    proc: &'a Proc,
}

impl PteLeaves<'_> {
    /// Mark a mapped writable-kind leaf present, writable and dirty so the
    /// first harvest reports its initial contents before clearing.
    fn mark_dirty(&self, va: usize) -> bool {
        let Some((word, _)) = leaf_at(self.proc, va) else { return false };
        let prev = word.fetch_or(PTE_P | PTE_WRITABLE | PTE_D, Ordering::AcqRel);
        prev & PTE_P == PTE_P
            && prev & (PTE_WRITABLE | PTE_D) != (PTE_WRITABLE | PTE_D)
    }
}

impl DirtyLeaves for PteLeaves<'_> {
    fn leaf(&self, va: usize) -> Option<(u64, usize)> {
        leaf_at(self.proc, va).map(|(word, size)| (word.load(Ordering::Acquire), size))
    }

    fn clear_dirty(&self, va: usize, _size: usize) -> bool {
        let Some((word, _)) = leaf_at(self.proc, va) else { return false };
        let prev = word.fetch_and(!PTE_D, Ordering::AcqRel);
        prev & (PTE_P | PTE_D) == PTE_P | PTE_D
    }
}

/// One walk: the exact dirty `vpage`s and whether any leaf was cleared.
struct Harvest {
    dirty: Vec<u64>,
    cleared: bool,
}

/// Walk `pages` (`vpage`, mapped size, safe-to-write-protect), collect
/// every dirty 4 KiB page and clear the dirty bit where asked.  `fence`
/// runs after the last clear, before this returns — the ordering that
/// makes a returned harvest safe.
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
        if word & (PTE_P | PTE_D) != PTE_P | PTE_D || word & PTE_WRITABLE == 0 {
            continue;
        }
        let size = leaf_size;
        let first = if size == PAGE_SIZE_2M { vpage & !511 } else { vpage };
        let count = if size == PAGE_SIZE_2M { 512 } else { 1 };
        for i in 0..count {
            dirty.push(first + i);
        }
        if clear && clearable && leaves.clear_dirty(va, size) {
            cleared = true;
        }
    }
    if cleared {
        fence();
    }
    Harvest { dirty, cleared }
}

/// The synchronous per-`Mm` barrier: this CPU's TLB first, then the
/// IPI-acknowledged shootdown on every other online CPU.  Callers hold no
/// lock (`PROC_TABLE` must never span the IPI wait).
fn fence_pte_clears() {
    port::smp::local_tlb_flush(None);
    port::smp::request_shootdown(None);
}

fn writable_kind(kind: SegKind) -> bool {
    matches!(kind, SegKind::Data | SegKind::Bss | SegKind::Stack | SegKind::Tos | SegKind::Attached)
}

/// Every mapped writable page of `proc`, as `(vpage, size, clearable)`.
/// The caller holds `PROC_TABLE` (the log walk's `for_each_in_block_held`
/// contract) and nothing else.
fn mapped_pages(proc: &Proc) -> Vec<(u64, usize, bool)> {
    let mut pages = Vec::new();
    let blocks = proc.mapping_log.block_count();
    for block in 0..blocks {
        proc.mapping_log.for_each_in_block_held(block, |rec: MappingRecord| {
            if writable_kind(rec.kind) {
                pages.push(((rec.va >> 12) as u64, rec.size, true));
            }
        });
    }
    pages
}

// ---------------------------------------------------------------------------
// Segment descriptors and security flags
// ---------------------------------------------------------------------------

/// The canonical `ProcSnapHeader`/`DirtyMapHeader` security bits.  A
/// private process (factotum's `private`) implies the non-swappable
/// pair: both encoders must refuse it fail-closed.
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

/// Build the sorted, non-overlapping `DirtySegmentDesc` table: the
/// image's page ranges resolved to their page kinds, then the heap, the
/// stack window, the Tos and every attached segment.  Read-only
/// executable pages land as `READ|EXEC` + Immutable and never overlap a
/// writable run.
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
// The hook implementation
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Snapshot capture / restore helpers (Wave 2 P2B)
// ---------------------------------------------------------------------------

const TOS_PAGE_VA: usize = USTACKTOP - PAGE_SIZE_4K;
const TOS_SIZE: usize = 88;
const TOS_CYCLEFREQ: usize = 40;
const MXCSR_OFFSET: usize = 24;
const FXSAVE_RESERVED_END: usize = 512;
const XSTATE_BV_OFFSET: usize = 512;
const XCOMP_BV_OFFSET: usize = 520;
const XSAVE_HEADER_END: usize = 576;

fn tos_cyclefreq_offset() -> usize {
    let seed = (USTACKTOP - TOS_SIZE) & !0xf;
    seed - TOS_PAGE_VA + TOS_CYCLEFREQ
}

fn restamp_tos_cyclefreq(page: &mut [u8], hz: u64) -> Result<()> {
    if page.len() != TOS_PAGE_BYTES {
        return Err("proc_mig: invalid tos page length");
    }
    let off = tos_cyclefreq_offset();
    if off.checked_add(8).is_none_or(|end| end > page.len()) {
        return Err("proc_mig: tos page too small for cyclefreq");
    }
    page[off..off + 8].copy_from_slice(&hz.to_le_bytes());
    Ok(())
}

fn sanitize_fp_state(area: &mut [u8; FPU_BYTES]) {
    let mut mxcsr = u32::from_le_bytes(area[MXCSR_OFFSET..MXCSR_OFFSET + 4].try_into().unwrap());
    mxcsr &= 0xffff;
    area[MXCSR_OFFSET..MXCSR_OFFSET + 4].copy_from_slice(&mxcsr.to_le_bytes());
    area[416..FXSAVE_RESERVED_END].fill(0);
    let mut xstate_bv =
        u64::from_le_bytes(area[XSTATE_BV_OFFSET..XSTATE_BV_OFFSET + 8].try_into().unwrap());
    xstate_bv &= 0x7;
    area[XSTATE_BV_OFFSET..XSTATE_BV_OFFSET + 8].copy_from_slice(&xstate_bv.to_le_bytes());
    area[XCOMP_BV_OFFSET..XSAVE_HEADER_END].fill(0);
}

fn ms_to_ticks(ms: u64) -> u64 {
    let tick = crate::platform::q35::timer::TICK_MS;
    if ms == 0 { 0 } else { ms.div_ceil(tick) }
}

fn capture_segments_layout(
    proc: &Proc,
    extra_attached: &[AttachedSeg],
) -> Result<MigSegmentsLayout> {
    let descs = build_segment_descs_extra(proc.segments.as_ref(), extra_attached);
    let (heap, stack, tos, entry) = match proc.segments.as_ref() {
        Some(s) => (
            (s.heap.start() as u64, s.heap.end() as u64),
            (s.stack.start() as u64, s.stack.end() as u64),
            (s.tos.start() as u64, s.tos.end() as u64),
            s.image.entry() as u64,
        ),
        None => ((0, 0), (0, 0), (0, 0), 0),
    };
    let layout = MigSegmentsLayout { segments: descs, heap, stack, tos, entry };
    layout.validate()?;
    Ok(layout)
}

fn capture_tos_page(proc: &Proc) -> Result<Vec<u8>> {
    if proc.pml4_pa == 0 {
        return Err("proc_mig: thread has no address space");
    }
    let va = TOS_PAGE_VA;
    let Some((slot, size)) = crate::proc::pml4_leaf_slot_with_size(proc.pml4_pa, va) else {
        return Err("proc_mig: thread has no Tos page");
    };
    let pte = crate::proc::pte_load(slot);
    if pte & PTE_P == 0 {
        return Err("proc_mig: thread has no Tos page");
    }
    let base = pte & crate::proc::PTE_PA_MASK;
    let pa = if size == PAGE_SIZE_2M {
        base + (va as u64 & (PAGE_SIZE_2M as u64 - 1))
    } else {
        base
    };
    let mut page = vec![0u8; TOS_PAGE_BYTES];
    read_frame_into(pa, &mut page);
    Ok(page)
}

fn capture_private_stack(proc: &Proc, collect_stack: bool) -> Vec<(u64, Vec<u8>)> {
    let mut pages = Vec::new();
    let blocks = proc.mapping_log.block_count();
    for block in 0..blocks {
        proc.mapping_log.for_each_in_block_held(block, |rec: MappingRecord| {
            let is_stack =
                rec.kind == SegKind::Attached || (collect_stack && rec.kind == SegKind::Stack);
            if !is_stack {
                return;
            }
            if rec.size == PAGE_SIZE_2M {
                for i in 0..512usize {
                    let va = rec.va + i * PAGE_SIZE_4K;
                    if va == TOS_PAGE_VA {
                        continue;
                    }
                    let mut page = vec![0u8; PAGE_SIZE_4K];
                    read_frame_into(rec.phys as u64 + (i * PAGE_SIZE_4K) as u64, &mut page);
                    pages.push(((va >> 12) as u64, page));
                }
            } else if rec.va != TOS_PAGE_VA {
                let mut page = vec![0u8; PAGE_SIZE_4K];
                read_frame_into(rec.phys as u64, &mut page);
                pages.push(((rec.va >> 12) as u64, page));
            }
        });
    }
    pages.sort_by_key(|(page_no, _)| *page_no);
    pages
}

fn capture_member_thread(
    slot: usize,
    proc: &Proc,
) -> Result<(ProcSnapThread, ThreadExtMeta)> {
    let mut regs = vec![0u8; UREG_BYTES + FPU_BYTES];
    if !proc.frame.is_null() {
        // SAFETY: `frame` names the saved `Ureg` at the top of this
        // proc's live kernel stack (or its syscall-stashed frame).  The
        // caller holds PROC_TABLE and the group is frozen, so the owning
        // CPU has left the stack: the 184 bytes are stable for the copy.
        // Audited in UNSAFE-AUDIT.md.
        let bytes = unsafe { core::slice::from_raw_parts(proc.frame as *const u8, UREG_BYTES) };
        regs[..UREG_BYTES].copy_from_slice(bytes);
    }
    regs[UREG_BYTES..].copy_from_slice(&proc.fpsave.area);

    let mut stack = Vec::with_capacity(16);
    let (lo, hi) = proc
        .segments
        .as_ref()
        .map(|segments| (segments.stack.start() as u64, segments.stack.end() as u64))
        .unwrap_or((0, 0));
    stack.extend_from_slice(&lo.to_le_bytes());
    stack.extend_from_slice(&hi.to_le_bytes());

    let mut flags = 0u32;
    if proc.stack_shared {
        flags |= THREAD_FLAG_RFSTACK;
    }
    if proc.notified {
        flags |= THREAD_FLAG_NOTIFIED;
    }
    if proc.notify_handler.is_some() {
        flags |= THREAD_FLAG_HAS_NOTIFY_HANDLER;
    }
    let (note_stack_lo, note_stack_hi) =
        proc.note_stack.map(|s| (s.start, s.end)).unwrap_or((0, 0));
    let now = crate::platform::q35::timer::ticks();
    let sleep_rem_ms = if proc.sleep_rem_ms != 0 {
        proc.sleep_rem_ms
    } else if proc.sleep_until > now {
        proc.sleep_until
            .saturating_sub(now)
            .saturating_mul(crate::platform::q35::timer::TICK_MS)
    } else {
        0
    };
    let alarm_rem_ms = if proc.alarm_at > now {
        proc.alarm_at
            .saturating_sub(now)
            .saturating_mul(crate::platform::q35::timer::TICK_MS)
    } else {
        0
    };
    let errstr: Vec<u8> = proc.errstr.iter().copied().take_while(|&b| b != 0).collect();
    let pending_notes: Vec<Vec<u8>> = proc
        .note_queue
        .iter()
        .map(|note| note.buf[..note.len.min(ERRMAX)].to_vec())
        .collect();
    let tid = u32::try_from(proc.pid).map_err(|_| "proc_mig: pid out of range")?;
    let meta = ThreadExtMeta {
        tid,
        flags,
        notify_handler: proc.notify_handler.unwrap_or(0),
        note_ureg: proc.note_ureg,
        note_stack_lo,
        note_stack_hi,
        sleep_rem_ms,
        alarm_rem_ms,
        tos_page: capture_tos_page(proc)?,
        private_stack_pages: if slot > 0 {
            capture_private_stack(proc, !proc.stack_shared)
        } else {
            Vec::new()
        },
        errstr,
        pending_notes,
    };
    meta.validate()?;
    Ok((ProcSnapThread { slot: slot as u32, regs, stack }, meta))
}

struct CapturedFdMeta {
    fd: u32,
    mode: u32,
    dev: usize,
    devno: u32,
    qid: port::dat::Qid,
    path: Vec<u8>,
    offset: u64,
    shared_off_id: usize,
    cexec: bool,
    untrusted: bool,
    rclose: bool,
    mnt_fid: Option<u32>,
    sealed: bool,
    sealed_handle: Option<[u8; 8]>,
    pipe_end: Option<u8>,
    pipe_snapshot: Option<(Vec<u8>, Vec<u8>, bool, bool)>,
}

struct CapturedFds {
    fds: Vec<SnapFdRecord>,
    fd_aux: Vec<SnapFdAux>,
    pipes: Vec<SnapPipeState>,
}

fn mount_slot_for_path(mount_points: &BTreeMap<u32, Vec<u8>>, path: &[u8]) -> u32 {
    let mut best: Option<(usize, u32)> = None;
    for (&slot, point) in mount_points {
        let point = if point == b"/" { b"".as_slice() } else { point.as_slice() };
        let matches = if point.is_empty() {
            true
        } else {
            path == point
                || (path.starts_with(point) && path.get(point.len()) == Some(&b'/'))
        };
        if matches {
            let len = point.len();
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, slot));
            }
        }
    }
    best.map(|(_, slot)| slot).unwrap_or(0)
}

fn capture_fds(
    fd_group: &Lock<FdGroup<MAX_FDS>>,
    share_fgrp: bool,
    mount_points: &BTreeMap<u32, Vec<u8>>,
) -> Result<CapturedFds> {
    let mut metas = Vec::new();
    {
        let node = LockNode::new();
        let guard = fd_group.lock(&node);
        for (fd, mode) in guard.list_open() {
            let Some(chan) = guard.get(fd) else { continue };
            let Ok(fd) = u32::try_from(fd) else { continue };
            let mnt_fid = chan.mnt_fid_value();
            let sealed = chan.dev == DEV_MNT && port::devmnt::sealed_transport(chan).is_some();
            let sealed_handle = if sealed {
                match (chan.mnt_session(), mnt_fid) {
                    (Some(mnt), Some(fid)) => mnt.sealed_handle_for_test(fid),
                    _ => None,
                }
            } else {
                None
            };
            let (pipe_end, pipe_snapshot) = if chan.dev == DEV_PIPE {
                let end = match chan.qid.path & 0x1f {
                    1 => 0,
                    2 => 1,
                    _ => return Err("proc_mig: unsupported local descriptor"),
                };
                let snapshot = port::devpipe::snapshot_queues(chan)
                    .ok_or("proc_mig: pipe descriptor missing queue state")?;
                (Some(end), Some(snapshot))
            } else {
                (None, None)
            };
            metas.push(CapturedFdMeta {
                fd,
                mode,
                dev: chan.dev,
                devno: chan.devno,
                qid: chan.qid,
                path: chan.path.clone(),
                offset: chan.shared_offset(),
                shared_off_id: chan.shared_offset_identity(),
                cexec: chan.cexec,
                untrusted: chan.untrusted_wire,
                rclose: chan.rclose_active(),
                mnt_fid,
                sealed,
                sealed_handle,
                pipe_end,
                pipe_snapshot,
            });
        }
    }

    let mut offset_groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (idx, meta) in metas.iter().enumerate() {
        if meta.dev == DEV_CONS {
            continue;
        }
        offset_groups.entry(meta.shared_off_id).or_default().push(idx);
    }
    let mut shared_off_ids = vec![0u32; metas.len()];
    let mut next_off_group = 1u32;
    for indices in offset_groups.values() {
        if indices.len() < 2 {
            continue;
        }
        for &idx in indices {
            shared_off_ids[idx] = next_off_group;
        }
        next_off_group = next_off_group
            .checked_add(1)
            .ok_or("proc_mig: too many shared offset groups")?;
    }

    let mut pipe_ids: BTreeMap<u64, u32> = BTreeMap::new();
    let mut pipes = Vec::new();
    let mut next_pipe_group = 1u32;
    let mut fd_aux = Vec::with_capacity(metas.len());
    let mut fds = Vec::with_capacity(metas.len());
    for (idx, meta) in metas.iter().enumerate() {
        let mount_slot = if meta.dev == DEV_MNT {
            mount_slot_for_path(mount_points, &meta.path)
        } else {
            0
        };
        let payload = match meta.dev {
            DEV_PIPE => SnapFdPayload::LocalSynthetic {
                dev_letter: dev_letter(meta.dev),
                sub_kind: meta.dev as u8,
            },
            DEV_MNT => {
                if meta.sealed {
                    let handle_bytes = meta
                        .sealed_handle
                        .ok_or("proc_mig: stateful descriptor without a server handle")?;
                    let handle = port::migration_wire::StatefulHandle::from_wire(&handle_bytes)
                        .map_err(|_| "proc_mig: invalid stateful handle")?;
                    SnapFdPayload::Stateful {
                        handle,
                        lease_generation: 0,
                        volatility: VolatilityClass::Volatile,
                        chan_untrusted_wire: meta.untrusted,
                    }
                } else {
                    SnapFdPayload::LocalSynthetic {
                        dev_letter: dev_letter(meta.dev),
                        sub_kind: meta.dev as u8,
                    }
                }
            }
            DEV_CONS | DEV_ROOT | DEV_ENV | DEV_DUP => SnapFdPayload::LocalSynthetic {
                dev_letter: dev_letter(meta.dev),
                sub_kind: meta.dev as u8,
            },
            _ => return Err("proc_mig: unsupported local descriptor"),
        };
        let (pipe_group_id, pipe_end) = if meta.dev == DEV_PIPE {
            let pipe_key = meta.qid.path >> 5;
            let id = match pipe_ids.get(&pipe_key) {
                Some(&id) => id,
                None => {
                    let id = next_pipe_group;
                    next_pipe_group = next_pipe_group
                        .checked_add(1)
                        .ok_or("proc_mig: too many pipe groups")?;
                    let snap = meta
                        .pipe_snapshot
                        .as_ref()
                        .ok_or("proc_mig: pipe descriptor missing queue state")?;
                    pipe_ids.insert(pipe_key, id);
                    pipes.push(SnapPipeState {
                        pipe_group_id: id,
                        end0_closed: snap.2,
                        end1_closed: snap.3,
                        q0: snap.0.clone(),
                        q1: snap.1.clone(),
                    });
                    id
                }
            };
            (id, meta.pipe_end.unwrap_or(0))
        } else {
            (0, 0)
        };
        let mut chan_flags = 0u16;
        if meta.cexec {
            chan_flags |= FD_FLAG_CEXEC;
        }
        if meta.rclose {
            chan_flags |= FD_FLAG_RCLOSE;
        }
        if meta.untrusted {
            chan_flags |= FD_FLAG_UNTRUSTED_WIRE;
        }
        if share_fgrp {
            chan_flags |= FD_FLAG_SHARED_FGRP;
        }
        fds.push(SnapFdRecord {
            fd: meta.fd,
            open_mode: (meta.mode & 0xff) as u8,
            mount_slot,
            offset: meta.offset,
            payload,
        });
        fd_aux.push(SnapFdAux {
            fd: meta.fd,
            chan_flags,
            shared_off_group: shared_off_ids[idx],
            pipe_group_id,
            pipe_end,
            path: meta.path.clone(),
        });
    }
    Ok(CapturedFds { fds, fd_aux, pipes })
}

fn build_segments_layout_ok(layout: &MigSegmentsLayout) -> Result<Segments> {
    build_segments_from_layout(layout)
}

fn close_chans(chans: &mut Vec<Chan>) {
    for c in chans.drain(..) {
        port::namec::close_chan(&c);
    }
}

fn discard_groups(
    pgrp: &Arc<Lock<Pgrp>>,
    fd_group: &Arc<Lock<FdGroup<MAX_FDS>>>,
) {
    let mut mounts = {
        let node = LockNode::new();
        pgrp.lock(&node).take_mount_chans()
    };
    close_chans(&mut mounts);
    let mut fds = {
        let node = LockNode::new();
        fd_group.lock(&node).drain_all()
    };
    close_chans(&mut fds);
}

fn resolve_path_chan(
    path: &[u8],
    slash: &Chan,
    dot: &Chan,
    pgrp: &Lock<Pgrp>,
    mode: port::namec::NamecMode,
) -> Result<Chan> {
    port::namec::namec(path, slash, dot, pgrp, mode)
        .map_err(|_| "proc_mig: namespace path resolution failed")
}

fn open_resolved_chan(
    path: &[u8],
    slash: &Chan,
    dot: &Chan,
    pgrp: &Lock<Pgrp>,
    open_mode: u32,
) -> Result<Chan> {
    let c = resolve_path_chan(path, slash, dot, pgrp, port::namec::NamecMode::Open)?;
    match port::namec::open_chan(&c, open_mode) {
        Ok(opened) => {
            drop(c);
            Ok(opened)
        }
        Err(err) => {
            port::namec::close_chan(&c);
            Err(err)
        }
    }
}

fn try_open_remote_source(
    spec: &[u8],
    slash: &Chan,
    pgrp: &Lock<Pgrp>,
) -> Result<Chan> {
    if spec.starts_with(b"#|") || spec.starts_with(b"#D") || spec.starts_with(b"#I") {
        return Err("proc_mig: remote mount session is not replayable");
    }
    let conn =
        resolve_path_chan(spec, slash, slash, pgrp, port::namec::NamecMode::Open)?;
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
        let Ok(tgt) =
            port::namec::namec(mount_point, slash, slash, pg.as_ref(), port::namec::NamecMode::MountTarget)
        else {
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
        let order = entry.flags & NS_FLAG_ORDER_MASK;
        if order == 3 {
            return Err("proc_mig: bad mount order bits");
        }
        let kind_bits = (entry.flags & NS_FLAG_KIND_MASK) >> NS_FLAG_KIND_SHIFT;
        let kind = MountRecordKind::from_u8(kind_bits as u8)
            .ok_or("proc_mig: unknown mount replay kind")?;
        let bind_flags = (entry.flags & !NS_FLAG_KIND_MASK) as u32;
        let tgt = resolve_path_chan(
            &entry.mount_point,
            slash,
            slash,
            pgrp.as_ref(),
            port::namec::NamecMode::MountTarget,
        )?;
        let source = match kind {
            MountRecordKind::DevAttach | MountRecordKind::LocalBind => {
                match resolve_path_chan(
                    &entry.spec,
                    slash,
                    slash,
                    pgrp.as_ref(),
                    port::namec::NamecMode::BindSource,
                ) {
                    Ok(c) => c,
                    Err(err) => {
                        port::namec::close_chan(&tgt);
                        return Err(err);
                    }
                }
            }
            MountRecordKind::Remote9p => {
                match try_open_remote_source(&entry.spec, slash, pgrp.as_ref()) {
                    Ok(c) => c,
                    Err(_) => match adopt_existing_mount(&entry.mount_point, slash, no_legacy) {
                        Some(c) => c,
                        None => {
                            port::namec::close_chan(&tgt);
                            return Err("proc_mig: remote 9P mount is not replayable");
                        }
                    },
                }
            }
        };
        if no_legacy && source.untrusted_wire {
            port::namec::close_chan(&source);
            port::namec::close_chan(&tgt);
            return Err("bind: permission denied: RFNOLEGACY");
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
            Ok((_, mut evicted)) => {
                close_chans(&mut evicted);
            }
            Err((msg, failed)) => {
                port::namec::close_chan(&failed);
                return Err(msg);
            }
        }
    }
    if snap.ext.as_ref().is_some_and(|ext| ext.noattach) {
        let node = LockNode::new();
        pgrp.lock(&node).set_noattach();
    }
    Ok(())
}

fn build_env_group(pairs: &[(Vec<u8>, Vec<u8>)]) -> Result<Arc<Lock<EnvGroup>>> {
    let mut group = EnvGroup::new();
    for (key, value) in pairs {
        let qid = group.create(key)?;
        group.write(qid, value, 0)?;
    }
    Ok(Arc::new(Lock::new("env", group)))
}

fn resolve_dot(
    slash: &Chan,
    pgrp: &Lock<Pgrp>,
    ext: &SnapProcExt,
) -> Result<Chan> {
    let path: &[u8] = if ext.cwd.is_empty() { b"/" } else { ext.cwd.as_slice() };
    let c = resolve_path_chan(path, slash, slash, pgrp, port::namec::NamecMode::ToDir)?;
    if c.qid.typ & port::dat::QTDIR == 0 {
        port::namec::close_chan(&c);
        return Err("proc_mig: restored cwd is not a directory");
    }
    Ok(c)
}

fn parse_u64_decimal(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value = 0u64;
    for &b in bytes {
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(value)
}

#[allow(clippy::too_many_arguments)]
fn restore_local_chan(
    dev: usize,
    path: &[u8],
    mode: u32,
    slash: &Chan,
    dot: &Chan,
    pgrp: &Lock<Pgrp>,
    env_group: &Lock<EnvGroup>,
    no_legacy: bool,
) -> Result<Chan> {
    match dev {
        DEV_CONS => {
            if path.is_empty() {
                let mut c = Chan::new(
                    DEV_CONS,
                    port::dat::Qid { path: 1, vers: 0, typ: 0 },
                    mode,
                );
                c.mark_open();
                return Ok(c);
            }
            let full = if path.starts_with(b"#") {
                path.to_vec()
            } else {
                let mut full = b"#c".to_vec();
                full.extend_from_slice(path);
                full
            };
            open_resolved_chan(&full, slash, dot, pgrp, mode)
        }
        DEV_ROOT => {
            if path.is_empty() {
                let root = port::devroot::root().ok_or("proc_mig: devroot not mounted")?;
                let attach = root.attach_root()?;
                let opened = port::namec::open_chan(&attach, mode)?;
                drop(attach);
                return Ok(opened);
            }
            open_resolved_chan(path, slash, dot, pgrp, mode)
        }
        DEV_ENV => {
            let trimmed = path.strip_prefix(b"#e").unwrap_or(path);
            let name = trimmed.strip_prefix(b"/").unwrap_or(trimmed);
            if name.is_empty() {
                let mut c =
                    Chan::new(DEV_ENV, port::dat::Qid { path: 0, vers: 0, typ: QTDIR }, mode);
                c.path = path.to_vec();
                c.mark_open();
                return Ok(c);
            }
            let qid = {
                let node = LockNode::new();
                let guard = env_group.lock(&node);
                let entry = guard
                    .get(name)
                    .ok_or("proc_mig: env descriptor missing from restored group")?;
                port::dat::Qid { path: entry.qid_path, vers: entry.vers, typ: 0 }
            };
            if qid.typ == QTDIR {
                return Err("proc_mig: invalid env descriptor");
            }
            let mut c = Chan::new(DEV_ENV, qid, mode & port::dat::OMASK);
            c.path = path.to_vec();
            c.mark_open();
            let _ = no_legacy;
            Ok(c)
        }
        DEV_DUP => {
            let trimmed = path.strip_prefix(b"#d").unwrap_or(path);
            let name = trimmed.strip_prefix(b"/").unwrap_or(trimmed);
            let (qid_path, typ) = if name.is_empty() {
                (0u64, port::dat::QTDIR)
            } else if let Some(digits) = name.strip_suffix(b"ctl") {
                let fd = parse_u64_decimal(digits)
                    .ok_or("proc_mig: malformed devdup descriptor path")?;
                (
                    fd.checked_mul(2)
                        .and_then(|v| v.checked_add(2))
                        .ok_or("proc_mig: devdup fd overflow")?,
                    0u8,
                )
            } else {
                let fd = parse_u64_decimal(name)
                    .ok_or("proc_mig: malformed devdup descriptor path")?;
                (
                    fd.checked_mul(2)
                        .and_then(|v| v.checked_add(1))
                        .ok_or("proc_mig: devdup fd overflow")?,
                    0u8,
                )
            };
            let mut c = Chan::new(DEV_DUP, port::dat::Qid { path: qid_path, vers: 0, typ }, mode & port::dat::OMASK);
            c.path = path.to_vec();
            c.mark_open();
            Ok(c)
        }
        DEV_MNT => {
            let qid = path
                .is_empty()
                .then_some(())
                .ok_or("proc_mig: mount descriptor has no path");
            if qid.is_err() {
                return Err("proc_mig: mount descriptor has no path");
            }
            open_resolved_chan(path, slash, dot, pgrp, mode)
        }
        _ => Err("proc_mig: unsupported local descriptor"),
    }
}

fn apply_chan_aux(chan: &mut Chan, aux: Option<&SnapFdAux>, no_legacy: bool) -> Result<()> {
    let flags = aux.map(|a| a.chan_flags).unwrap_or(0);
    chan.cexec = flags & FD_FLAG_CEXEC != 0;
    if flags & FD_FLAG_RCLOSE != 0 && !chan.rclose_active() {
        port::namec::mark_fd_state(chan, port::dat::ORCLOSE);
    }
    if flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
        chan.untrusted_wire = true;
    }
    if no_legacy && chan.untrusted_wire {
        return Err("open: permission denied: RFNOLEGACY");
    }
    Ok(())
}

fn publish_chan_offset(mut chan: Chan, offset: u64) -> Chan {
    if chan.shared_offset() == offset {
        return chan;
    }
    chan.offset = offset;
    chan.dup()
}

#[allow(clippy::too_many_arguments)]
fn restore_fds(
    fd_group: &Arc<Lock<FdGroup<MAX_FDS>>>,
    pgrp: &Arc<Lock<Pgrp>>,
    env_group: &Arc<Lock<EnvGroup>>,
    slash: &Chan,
    dot: &Chan,
    snap: &ProcSnapData,
    ext: &SnapProcExt,
    no_legacy: bool,
) -> Result<()> {
    let mut aux_by_fd: BTreeMap<u32, &SnapFdAux> = BTreeMap::new();
    for aux in &ext.fd_aux {
        aux.validate()?;
        if aux_by_fd.insert(aux.fd, aux).is_some() {
            return Err("proc_mig: duplicate snapshot fd aux");
        }
    }
    let mut pipe_states: BTreeMap<u32, &SnapPipeState> = BTreeMap::new();
    for pipe in &ext.pipes {
        pipe.validate()?;
        if pipe_states.insert(pipe.pipe_group_id, pipe).is_some() {
            return Err("proc_mig: duplicate snapshot pipe group");
        }
    }
    let mut records: Vec<&SnapFdRecord> = snap.fds.iter().collect();
    records.sort_by_key(|r| r.fd);
    let mut seen_fds = BTreeSet::new();
    let mut off_templates: BTreeMap<u32, Chan> = BTreeMap::new();
    let mut pipe_roots: BTreeMap<u32, Chan> = BTreeMap::new();
    for rec in records {
        if !seen_fds.insert(rec.fd) {
            return Err("proc_mig: duplicate snapshot fd");
        }
        rec.validate().map_err(|_| "proc_mig: invalid snapshot fd record")?;
        if rec.fd as usize >= port::fdgrp::FD_LIMIT {
            return Err("proc_mig: snapshot fd out of range");
        }
        let aux = aux_by_fd.get(&rec.fd).copied();
        let shared_group = aux.map(|a| a.shared_off_group).unwrap_or(0);
        let mode = rec.open_mode as u32;
        let mut chan = if shared_group != 0 {
            if let Some(template) = off_templates.get(&shared_group) {
                template.dup()
            } else {
                restore_one_fd_chan(
                    rec,
                    aux,
                    slash,
                    dot,
                    pgrp,
                    env_group,
                    &mut pipe_roots,
                    &pipe_states,
                    no_legacy,
                )?
            }
        } else {
            restore_one_fd_chan(
                rec,
                aux,
                slash,
                dot,
                pgrp,
                env_group,
                &mut pipe_roots,
                &pipe_states,
                no_legacy,
            )?
        };
        if let Err(err) = apply_chan_aux(&mut chan, aux, no_legacy) {
            port::namec::close_chan(&chan);
            return Err(err);
        }
        if chan.dev != DEV_PIPE {
            chan = publish_chan_offset(chan, rec.offset);
        } else {
            chan.offset = rec.offset;
        }
        let _ = mode;
        if shared_group != 0 && !off_templates.contains_key(&shared_group) {
            off_templates.insert(shared_group, chan.op_clone());
        }
        let mut holder = Some(chan);
        match port::fdgrp::install_at(fd_group, u64::from(rec.fd), &mut holder) {
            Some(evicted) => {
                if let Some(old) = evicted {
                    port::namec::close_chan(&old);
                }
            }
            None => {
                if let Some(c) = holder {
                    port::namec::close_chan(&c);
                }
                return Err("proc_mig: fd install refused");
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn restore_one_fd_chan(
    rec: &SnapFdRecord,
    aux: Option<&SnapFdAux>,
    slash: &Chan,
    dot: &Chan,
    pgrp: &Arc<Lock<Pgrp>>,
    env_group: &Arc<Lock<EnvGroup>>,
    pipe_roots: &mut BTreeMap<u32, Chan>,
    pipe_states: &BTreeMap<u32, &SnapPipeState>,
    no_legacy: bool,
) -> Result<Chan> {
    let mode = rec.open_mode as u32;
    let path = aux.map(|a| a.path.as_slice()).unwrap_or(&[]);
    let flags = aux.map(|a| a.chan_flags).unwrap_or(0);
    match rec.payload {
        SnapFdPayload::LocalSynthetic { dev_letter: _, sub_kind } => {
            let dev = sub_kind as usize;
            if dev == DEV_PIPE {
                let group_id = aux.map(|a| a.pipe_group_id).unwrap_or(0);
                if group_id == 0 {
                    return Err("proc_mig: pipe descriptor missing pipe group");
                }
                let pipe_end = aux.map(|a| a.pipe_end).unwrap_or(0);
                if pipe_end > 1 {
                    return Err("proc_mig: invalid pipe end");
                }
                let state = pipe_states
                    .get(&group_id)
                    .copied()
                    .ok_or("proc_mig: unknown pipe group")?;
                if (pipe_end == 0 && state.end0_closed) || (pipe_end == 1 && state.end1_closed) {
                    return Err("proc_mig: pipe descriptor names a closed end");
                }
                if !pipe_roots.contains_key(&group_id) {
                    let root = port::devpipe::attach_snapshot(
                        &state.q0,
                        &state.q1,
                        state.end0_closed,
                        state.end1_closed,
                    )?;
                    pipe_roots.insert(group_id, root);
                }
                let root = pipe_roots.get(&group_id).expect("inserted pipe root");
                let name: &[u8] = if pipe_end == 0 { b"data" } else { b"data1" };
                let walked = port::devpipe::walk(root, name)
                    .map_err(|_| "proc_mig: pipe walk failed")?;
                let mut opened = port::devpipe::open(&walked, mode)
                    .map_err(|_| "proc_mig: pipe open failed")?;
                opened.mark_open();
                opened.path = path.to_vec();
                if flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
                    opened.untrusted_wire = true;
                }
                if no_legacy && opened.untrusted_wire {
                    return Err("open: permission denied: RFNOLEGACY");
                }
                Ok(opened)
            } else if matches!(dev, DEV_CONS | DEV_ROOT | DEV_ENV | DEV_DUP | DEV_MNT) {
                restore_local_chan(
                    dev,
                    path,
                    mode,
                    slash,
                    dot,
                    pgrp.as_ref(),
                    env_group.as_ref(),
                    no_legacy,
                )
            } else {
                Err("proc_mig: unsupported local descriptor")
            }
        }
        SnapFdPayload::Stateless { .. } => {
            if path.is_empty() {
                return Err("proc_mig: stateless mount descriptor has no path");
            }
            open_resolved_chan(path, slash, dot, pgrp.as_ref(), mode)
        }
        SnapFdPayload::Stateful { chan_untrusted_wire, .. } => {
            if no_legacy && (chan_untrusted_wire || (flags & FD_FLAG_UNTRUSTED_WIRE != 0)) {
                return Err("open: permission denied: RFNOLEGACY");
            }
            if path.is_empty() {
                return Err("proc_mig: stateful mount descriptor has no path");
            }
            let mut c = open_resolved_chan(path, slash, dot, pgrp, mode)?;
            if chan_untrusted_wire {
                c.untrusted_wire = true;
            }
            if no_legacy && c.untrusted_wire {
                port::namec::close_chan(&c);
                return Err("open: permission denied: RFNOLEGACY");
            }
            Ok(c)
        }
    }
}

fn install_private_user_page(
    proc: &mut Proc,
    va: usize,
    kind: SegKind,
    bytes: &[u8],
) -> Result<()> {
    if va >= USTACKTOP || !va.is_multiple_of(PAGE_SIZE_4K) || bytes.len() != PAGE_SIZE_4K {
        return Err("proc_mig: invalid private page mapping");
    }
    let old = proc.mapping_log.get(va);
    if old.is_some_and(|rec| rec.size == PAGE_SIZE_2M) {
        return Err("proc_mig: private page overlaps a 2 MiB mapping");
    }
    let pa = crate::proc::alloc_phys_page()?;
    write_frame(pa, bytes);
    if let Err(err) = crate::proc::fault::map_user_leaf(proc, va, pa, kind.pte()) {
        crate::proc::free_phys_page(pa);
        return Err(err);
    }
    if let Err(err) = crate::proc::fault::record_mapping(proc, va, pa, kind) {
        crate::proc::pml4_unmap_user(proc.pml4_pa, va);
        crate::proc::free_phys_page(pa);
        return Err(err);
    }
    let old_stage = proc.mig_aead_stage.as_ref().and_then(|stage| {
        let node = LockNode::new();
        stage.lock(&node).take((va >> 12) as u64)
    });
    if let Some(old) = old
        && crate::proc::release_user_page(old.phys as u64)
    {
        zeroize_and_free_page(old.phys as u64);
    }
    if let Some(old) = old_stage {
        zeroize_and_free_page(old.frame_pa);
    }
    Ok(())
}

fn plant_thread_frame(proc: &mut Proc, ureg: &Ureg) -> *mut Ureg {
    let top_pa = proc.kstack_pas[crate::proc::KSTACK_PAGES - 1];
    let off = PAGE_SIZE_4K - core::mem::size_of::<Ureg>();
    // SAFETY: top_pa names this proc's top kstack page recorded at
    // construction and off..off+184 lies inside it; dst is aligned for one
    // Ureg; the proc is a frozen migration container owned under
    // MIG_MUTATE, so nothing aliases the frame until the first ring-3 entry.
    unsafe {
        let dst = crate::proc::phys_ptr_mut(top_pa).add(off) as *mut Ureg;
        core::ptr::write(dst, ureg.clone());
    }
    (proc.kstack_top - core::mem::size_of::<Ureg>()) as *mut Ureg
}

fn validate_snapshot_thread(
    slot: usize,
    thread: &ProcSnapThread,
    meta: &ThreadExtMeta,
    segments: &Segments,
) -> Result<()> {
    if thread.regs.len() != UREG_BYTES + FPU_BYTES {
        return Err("proc_mig: malformed snapshot thread registers");
    }
    meta.validate()?;
    if meta.tos_page.len() != TOS_PAGE_BYTES {
        return Err("proc_mig: snapshot thread missing Tos page");
    }
    if meta.pending_notes.len() > NOTE_QUEUE_CAP {
        return Err("proc_mig: too many pending notes");
    }
    if slot > 0 {
        for (page_no, page) in &meta.private_stack_pages {
            if page.len() != PAGE_SIZE_4K {
                return Err("proc_mig: malformed private stack page");
            }
            let va = usize::try_from(*page_no)
                .ok()
                .and_then(|p| p.checked_mul(PAGE_SIZE_4K))
                .filter(|&va| va < USTACKTOP && va != TOS_PAGE_VA)
                .ok_or("proc_mig: private stack page outside stack window")?;
            let in_stack = va >= segments.stack.start() && va < segments.stack.end();
            let in_attached =
                segments.attached.iter().any(|seg| va >= seg.base && va < seg.top);
            if !in_stack && !in_attached {
                return Err("proc_mig: private stack page outside stack segment");
            }
        }
    }
    let mut ureg = Ureg::zeroed();
    ureg.restore_from_saved(&thread.regs[..UREG_BYTES]);
    ureg.force_user_return();
    if ureg.pc >= USTACKTOP as u64
        || ureg.sp >= USTACKTOP as u64
        || !Ureg::is_canonical_user_va(ureg.pc)
        || !Ureg::is_canonical_user_va(ureg.sp)
    {
        return Err("proc_mig: snapshot thread frame outside user space");
    }
    Ok(())
}

fn restore_thread(
    proc: &mut Proc,
    slot: usize,
    thread: &ProcSnapThread,
    meta: &ThreadExtMeta,
) -> Result<()> {
    if thread.regs.len() != UREG_BYTES + FPU_BYTES {
        return Err("proc_mig: malformed snapshot thread registers");
    }
    meta.validate()?;
    if meta.tos_page.len() != TOS_PAGE_BYTES {
        return Err("proc_mig: snapshot thread missing Tos page");
    }
    let mut tos = meta.tos_page.clone();
    let hz = crate::platform::q35::timer::tsc_hz().unwrap_or(0);
    restamp_tos_cyclefreq(&mut tos, hz)?;
    install_private_user_page(proc, TOS_PAGE_VA, SegKind::Tos, &tos)?;
    if slot > 0 {
        for (page_no, page) in &meta.private_stack_pages {
            if page.len() != PAGE_SIZE_4K {
                return Err("proc_mig: malformed private stack page");
            }
            let va = usize::try_from(*page_no)
                .ok()
                .and_then(|p| p.checked_mul(PAGE_SIZE_4K))
                .filter(|&va| va < USTACKTOP && va != TOS_PAGE_VA)
                .ok_or("proc_mig: private stack page outside stack window")?;
            let kind = proc
                .segments
                .as_ref()
                .and_then(|segments| segments.classify(va))
                .unwrap_or(SegKind::Stack);
            install_private_user_page(proc, va, kind, page)?;
        }
    }
    let mut fpu = FpState::DEFAULT;
    fpu.area.copy_from_slice(&thread.regs[UREG_BYTES..]);
    sanitize_fp_state(&mut fpu.area);
    proc.fpsave = fpu;
    proc.note_fpsave = FpState::DEFAULT;

    let mut ureg = Ureg::zeroed();
    ureg.restore_from_saved(&thread.regs[..UREG_BYTES]);
    ureg.force_user_return();
    if ureg.pc >= USTACKTOP as u64
        || ureg.sp >= USTACKTOP as u64
        || !Ureg::is_canonical_user_va(ureg.pc)
        || !Ureg::is_canonical_user_va(ureg.sp)
    {
        return Err("proc_mig: snapshot thread frame outside user space");
    }
    let frame = plant_thread_frame(proc, &ureg);
    proc.frame = frame;
    proc.blocked_in_kernel = false;
    proc.context.set_return(crate::proc::first_entry as *const () as u64);
    #[cfg(not(test))]
    proc.context.set_stack_pointer(proc.kstack_top as u64 - 0x400);
    proc.context.rbx = frame as u64;
    proc.wake_pending.store(false, Ordering::Release);
    proc.freeze_interrupt.store(false, Ordering::Release);
    proc.freeze_restart = false;
    proc.sleep_until = 0;
    proc.notify_handler = if meta.flags & THREAD_FLAG_HAS_NOTIFY_HANDLER != 0 {
        Some(meta.notify_handler)
    } else {
        None
    };
    proc.notified = meta.flags & THREAD_FLAG_NOTIFIED != 0;
    proc.note_ureg = meta.note_ureg;
    proc.note_stack = (meta.note_stack_hi > meta.note_stack_lo)
        .then_some(crate::proc::notes::StackRange::new(
            meta.note_stack_lo,
            meta.note_stack_hi,
        ));
    if meta.pending_notes.len() > NOTE_QUEUE_CAP {
        return Err("proc_mig: too many pending notes");
    }
    proc.note_queue.clear();
    for note in &meta.pending_notes {
        let mut out = crate::proc::Note { buf: [0u8; ERRMAX], len: note.len().min(ERRMAX - 1) };
        out.buf[..out.len].copy_from_slice(&note[..out.len]);
        proc.note_queue.push_back(out);
    }
    proc.errstr = [0u8; ERRMAX];
    let n = meta.errstr.len().min(ERRMAX - 1);
    proc.errstr[..n].copy_from_slice(&meta.errstr[..n]);
    proc.sleep_rem_ms = meta.sleep_rem_ms;
    let now = crate::platform::q35::timer::ticks();
    proc.alarm_at = if meta.alarm_rem_ms == 0 {
        0
    } else {
        now.saturating_add(ms_to_ticks(meta.alarm_rem_ms))
    };
    proc.stack_shared = meta.flags & THREAD_FLAG_RFSTACK != 0;
    Ok(())
}

fn abort_spawned_siblings(pids: &[u64]) {
    for &sib_pid in pids.iter().rev() {
        let marked = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            match table.procs.iter_mut().flatten().find(|p| p.pid == sib_pid) {
                Some(p) => {
                    p.state = ProcState::Moribund;
                    true
                }
                None => false,
            }
        };
        if marked {
            let _ = reap_one_member(sib_pid);
        }
    }
}

fn restore_inner(
    leader: &mut Proc,
    pid: u64,
    snap: &ProcSnapData,
    principal: Option<port::principal::Principal>,
    login_bytes: Option<&[u8]>,
    bound_principal: &mut bool,
    spawned: &mut Vec<u64>,
) -> Result<()> {
    if snap.arch != MigArch::X86_64 {
        return Err("proc_mig: snapshot architecture mismatch");
    }
    if snap.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
        return Err(NON_MIGRATABLE);
    }
    if let Some(p) = principal {
        let login = login_bytes.ok_or("proc_mig: snapshot v3 requires a login block")?;
        let bound = port::principal::bind_migrated(pid, login)?;
        if bound != p {
            return Err("proc_mig: snapshot principal mismatch");
        }
        *bound_principal = true;
    } else if login_bytes.is_some() {
        return Err("proc_mig: unexpected login block without a principal");
    }
    let ext = snap.ext.as_ref().ok_or("proc_mig: snapshot missing proc extension")?;
    let segments = build_segments_layout_ok(&ext.segments)?;
    if snap.threads.is_empty() || snap.threads.len() > port::migration_wire::MAX_SNAP_THREADS as usize {
        return Err("proc_mig: invalid snapshot thread count");
    }
    if ext.thread_ext.len() != snap.threads.len() {
        return Err("proc_mig: snapshot thread metadata count mismatch");
    }
    let thread_count = snap.threads.len();
    let mut threads: Vec<Option<&ProcSnapThread>> = vec![None; thread_count];
    for thread in &snap.threads {
        let slot = thread.slot as usize;
        if slot >= thread_count || threads[slot].is_some() {
            return Err("proc_mig: invalid snapshot thread slots");
        }
        threads[slot] = Some(thread);
    }
    let threads: Vec<&ProcSnapThread> =
        threads.into_iter().map(|t| t.ok_or("proc_mig: missing snapshot thread slot")).collect::<Result<_>>()?;
    for meta in &ext.thread_ext {
        meta.validate()?;
    }
    for (slot, (thread, meta)) in threads.iter().zip(ext.thread_ext.iter()).enumerate() {
        validate_snapshot_thread(slot, thread, meta, &segments)?;
    }
    for aux in &ext.fd_aux {
        aux.validate()?;
    }
    for pipe in &ext.pipes {
        pipe.validate()?;
    }
    let user = if ext.user.is_empty() {
        leader.user.clone()
    } else {
        ext.user.clone()
    };
    if principal.is_some() && user == b"none" {
        return Err("principal: unrepresentable snapshot identity");
    }
    let no_legacy = snap.sec_flags & PROC_SEC_RFNOLEGACY != 0;
    let env_group = build_env_group(&ext.env)?;
    let pgrp = Arc::new(Lock::new("pgrp", Pgrp::new()));
    let fd_group = Arc::new(Lock::new(
        "fdgrp",
        FdGroup::<MAX_FDS>::new(),
    ));
    let built = (|| -> Result<(Chan, Chan)> {
        let mut slash = match port::devroot::root() {
            Some(root) => root.attach_root()?,
            None => Chan::new(
                DEV_ROOT,
                port::dat::Qid { path: 0, vers: 0, typ: QTDIR },
                0,
            ),
        };
        if !ext.root.is_empty() && ext.root != b"/" {
            slash.path = ext.root.clone();
        }
        replay_ns_mounts(&pgrp, &slash, snap, no_legacy)?;
        let dot = resolve_dot(&slash, &pgrp, ext)?;
        restore_fds(&fd_group, &pgrp, &env_group, &slash, &dot, snap, ext, no_legacy)?;
        Ok((slash, dot))
    })();
    let (slash, dot) = match built {
        Ok(v) => v,
        Err(err) => {
            discard_groups(&pgrp, &fd_group);
            return Err(err);
        }
    };

    let restore_result = (|| -> Result<()> {
        restore_thread(leader, 0, threads[0], &ext.thread_ext[0])?;
        let leader_recs: Vec<MappingRecord> = {
            let mut recs = Vec::new();
            leader.mapping_log.for_each(|rec| {
                recs.push(rec);
            });
            recs
        };
        let share_fgrp = ext.fd_aux.iter().any(|a| a.chan_flags & FD_FLAG_SHARED_FGRP != 0);
        for (t, (thread, meta)) in
            threads.iter().zip(ext.thread_ext.iter()).enumerate().skip(1)
        {
            let sib_pid = crate::proc::alloc_mig_container()?;
            spawned.push(sib_pid);
            let mut sibling = crate::proc::mig_proc_guard(sib_pid)?;
            sibling.pgrp = Arc::clone(&pgrp);
            sibling.env_group = Arc::clone(&env_group);
            if share_fgrp {
                sibling.fd_group = Arc::clone(&fd_group);
            }
            sibling.segments = Some(segments.clone());
            sibling.text_source = leader.text_source.clone();
            sibling.exec_gen = leader.exec_gen;
            sibling.name = ext.name.clone();
            sibling.user = user.clone();
            sibling.no_legacy = no_legacy;
            sibling.stack_shared = meta.flags & THREAD_FLAG_RFSTACK != 0;
            port::principal::fork(pid, sib_pid)?;
            for rec in &leader_recs {
                if rec.kind == SegKind::Tos {
                    continue;
                }
                if rec.kind == SegKind::Stack && meta.flags & THREAD_FLAG_RFSTACK == 0 {
                    continue;
                }
                crate::proc::rfork_share_mapping(&mut sibling, rec)?;
            }
            crate::proc::rfmem_join(leader, &mut sibling);
            restore_thread(&mut sibling, t, thread, meta)?;
        }
        Ok(())
    })();
    if let Err(err) = restore_result {
        discard_groups(&pgrp, &fd_group);
        return Err(err);
    }

    leader.pgrp = Arc::clone(&pgrp);
    leader.env_group = Arc::clone(&env_group);
    leader.fd_group = Arc::clone(&fd_group);
    leader.slash = Some(slash);
    leader.dot = Some(dot);
    leader.segments = Some(segments);
    leader.name = ext.name.clone();
    leader.argv = ext.argv.clone();
    leader.user = user;
    leader.no_legacy = no_legacy;
    Ok(())
}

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
        if proc.pml4_pa == 0 {
            return Err("proc_mig: process has no user address space");
        }
        let mut cleared = false;
        if enabled {
            let pages = mapped_pages(proc);
            let leaves = PteLeaves { proc };
            for &(vpage, _, _) in &pages {
                if leaves.mark_dirty((vpage as usize) << 12) {
                    cleared = true;
                }
            }
            proc.dirty_tracking.store(true, Ordering::Release);
            proc.mm_epoch.fetch_add(1, Ordering::AcqRel);
        } else {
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
        let mut wake = Vec::new();
        {
            let mut table = PROC_TABLE.lock(&node);
            let (family, state, is_kproc, privatemem) =
                match table.procs.iter().flatten().find(|p| p.pid == pid) {
                    Some(target) => {
                        (target.rfmem_family, target.state, target.is_kproc, target.privatemem)
                    }
                    None => return Err("proc_mig: no such process"),
                };
            if state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if is_kproc {
                return Err("proc_mig: kernel process cannot be frozen");
            }
            if privatemem {
                return Err(NON_MIGRATABLE);
            }
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.pid == crate::proc::current_pid() {
                    return Err("proc_mig: cannot freeze the calling process");
                }
                if p.is_kproc {
                    return Err("proc_mig: kernel process cannot be frozen");
                }
                if p.privatemem {
                    return Err(NON_MIGRATABLE);
                }
                match p.state {
                    ProcState::Running => p.frozen.store(FROZEN_REQUESTED, Ordering::Release),
                    ProcState::Ready => {
                        p.state = ProcState::Blocked;
                        p.frozen.store(FROZEN_PARKED, Ordering::Release);
                    }
                    ProcState::Blocked => {
                        p.frozen.store(FROZEN_IDLE, Ordering::Release);
                        if p.blocked_in_kernel && (p.sleep_until != 0 || p.cons_waiting) {
                            p.freeze_interrupt.store(true, Ordering::Release);
                            p.wake_pending.store(true, Ordering::Release);
                            p.state = ProcState::Ready;
                            wake.push(p.pid);
                        }
                    }
                    ProcState::Moribund => {}
                }
            }
        }
        for wake_pid in wake {
            crate::proc::enqueue_ready(wake_pid);
        }
        kick_frozen_group(pid)?;
        if !wait_for_group_off_cpu(pid)? {
            let _ = self.thaw_group(pid);
            return Err(ERR_BLOCKED);
        }
        Ok(())
    }

    fn thaw_group(&self, pid: u64) -> Result<()> {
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
                // A wake that landed while frozen was held back; make the
                // thread runnable so its syscall loop re-checks.
                p.wake_pending.store(true, Ordering::Release);
                p.state = ProcState::Ready;
                crate::proc::enqueue_ready(p.pid);
            }
        }
        Ok(())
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
        if proc.pml4_pa == 0 {
            return Err("proc_mig: process has no user address space");
        }

        let segments = build_segment_descs(proc.segments.as_ref());
        let pages = mapped_pages(proc);
        let mut fence_pending = false;
        let leaves = PteLeaves { proc };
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
            arch: MigArch::X86_64,
            frozen,
            cleared: clear && harvest.cleared,
            generation,
            mm_epoch,
            proc_sec_flags: sec_flags,
            segments,
            dirty_vpages,
        })
    }

    fn create_mig_container(&self) -> Result<u64> {
        crate::proc::alloc_mig_container()
    }

    fn read_mig_segments(&self, pid: u64) -> Result<MigSegmentsLayout> {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let Some(proc) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
            return Err("proc_mig: no such process");
        };
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if proc.is_kproc {
            return Err("proc_mig: kernel process has no segments");
        }
        if proc.privatemem {
            return Err(NON_MIGRATABLE);
        }
        let segments = build_segment_descs(proc.segments.as_ref());
        let (heap, stack, tos, entry) = match proc.segments.as_ref() {
            Some(s) => (
                (s.heap.start() as u64, s.heap.end() as u64),
                (s.stack.start() as u64, s.stack.end() as u64),
                (s.tos.start() as u64, s.tos.end() as u64),
                s.image.entry() as u64,
            ),
            None => ((0, 0), (0, 0), (0, 0), 0),
        };
        let layout = MigSegmentsLayout { segments, heap, stack, tos, entry };
        layout.validate()?;
        Ok(layout)
    }

    fn read_proc_mem(&self, pid: u64, offset: u64, dst: &mut [u8]) -> Result<usize> {
        if !offset.is_multiple_of(PAGE_SIZE_4K as u64) {
            return Err("proc_mig: mem offset must be 4096-aligned");
        }
        if dst.is_empty() || !dst.len().is_multiple_of(PAGE_SIZE_4K) {
            return Err("proc_mig: mem buffer must be a non-zero 4096-multiple");
        }
        const PFN: usize = PAGE_SIZE_4K;
        for (idx, page) in dst.chunks_exact_mut(PFN).enumerate() {
            let va_u64 = offset
                .checked_add((idx * PFN) as u64)
                .ok_or("proc_mig: mem offset overflow")?;
            let va = usize::try_from(va_u64).map_err(|_| "proc_mig: mem offset overflow")?;
            if va_u64 >= USTACKTOP as u64
                || va_u64.checked_add(PFN as u64).is_none_or(|end| end > USTACKTOP as u64)
            {
                return Err("proc_mig: mem read outside user space");
            }
            let mut copied = false;
            let mut image_read: Option<(crate::proc::ByteSource, port::image::PageRead)> = None;
            {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                let Some(proc) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                    return Err("proc_mig: no such process");
                };
                if proc.state == ProcState::Moribund {
                    return Err("proc_mig: no such process");
                }
                if proc.is_kproc {
                    return Err("proc_mig: kernel process has no memory");
                }
                if proc.privatemem {
                    return Err(NON_MIGRATABLE);
                }
                let Some(segments) = proc.segments.as_ref() else {
                    return Err("proc_mig: process has no segments");
                };
                if !segments.covers(va, va + PFN) {
                    return Err("proc_mig: mem read outside segments");
                }
                let Some(kind) = segments.classify(va) else {
                    return Err("proc_mig: mem read outside segments");
                };
                if proc.pml4_pa != 0
                    && let Some((slot, size)) =
                        crate::proc::pml4_leaf_slot_with_size(proc.pml4_pa, va)
                {
                    let pte = crate::proc::pte_load(slot);
                    if pte & PTE_P != 0 {
                        let base = pte & crate::proc::PTE_PA_MASK;
                        let pa = if size == PAGE_SIZE_2M {
                            base + (va as u64 & (PAGE_SIZE_2M as u64 - 1))
                        } else {
                            base
                        };
                        read_frame_into(pa, page);
                        copied = true;
                    }
                }
                if !copied {
                    match kind {
                        SegKind::Text | SegKind::Rodata | SegKind::Data => {
                            let source = proc
                                .text_source
                                .as_ref()
                                .ok_or("proc_mig: process has no byte source")?;
                            let read = segments
                                .image
                                .page(va)
                                .map(|info| info.read)
                                .unwrap_or(port::image::PageRead::ZERO);
                            image_read = Some((source.clone(), read));
                        }
                        _ => {
                            page.fill(0);
                            copied = true;
                        }
                    }
                }
            }
            if !copied {
                let (source, read) = image_read.ok_or("proc_mig: mem read failed")?;
                page.fill(0);
                if read.len > 0 {
                    let end = read
                        .into
                        .checked_add(read.len)
                        .ok_or("proc_mig: malformed image page read")?;
                    if end > PFN {
                        return Err("proc_mig: malformed image page read");
                    }
                    source.read_at(read.file_off, &mut page[read.into..end])?;
                }
            }
        }
        Ok(dst.len())
    }

    fn install_mig_segments(&self, pid: u64, layout: &MigSegmentsLayout) -> Result<()> {
        let segments = build_segments_from_layout(layout)?;
        let mutate_node = LockNode::new();
        let _mutate = MIG_MUTATE.lock(&mutate_node);
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(proc) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
            return Err("proc_mig: no such process");
        };
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if !proc.is_mig_container {
            return Err("proc_mig: not a migration container");
        }
        if proc.frozen.load(Ordering::Acquire) == FROZEN_NONE {
            return Err("proc_mig: migration container is not frozen");
        }
        proc.segments = Some(segments);
        Ok(())
    }

    fn write_proc_mem(&self, pid: u64, offset: u64, src: &[u8]) -> Result<usize> {
        if !offset.is_multiple_of(PAGE_SIZE_4K as u64) {
            return Err("proc_mig: mem offset must be 4096-aligned");
        }
        if src.is_empty() || !src.len().is_multiple_of(PAGE_SIZE_4K) {
            return Err("proc_mig: mem buffer must be a non-zero 4096-multiple");
        }
        let mutate_node = LockNode::new();
        let _mutate = MIG_MUTATE.lock(&mutate_node);
        let mut proc_guard = crate::proc::mig_proc_guard(pid)?;
        let (segments, pml4_pa) = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let Some(q) = table.procs.iter().flatten().find(|q| q.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            if q.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !q.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if q.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                return Err("proc_mig: migration container is not frozen");
            }
            let Some(segments) = q.segments.clone() else {
                return Err("proc_mig: migration container has no segments");
            };
            if q.pml4_pa == 0 {
                return Err("proc_mig: migration container has no address space");
            }
            (segments, q.pml4_pa)
        };
        let descs = build_segment_descs(Some(&segments));
        for idx in 0..src.len() / PAGE_SIZE_4K {
            let va_u64 = offset
                .checked_add((idx * PAGE_SIZE_4K) as u64)
                .ok_or("proc_mig: mem offset overflow")?;
            if va_u64 >= USTACKTOP as u64
                || va_u64
                    .checked_add(PAGE_SIZE_4K as u64)
                    .is_none_or(|end| end > USTACKTOP as u64)
            {
                return Err("proc_mig: mem write outside user space");
            }
            let vpage = va_u64 >> 12;
            let Some(desc) = desc_at_pages(&descs, vpage) else {
                return Err("proc_mig: mem write outside segments");
            };
            let _ = leaf_for_dirty_flags(desc.seg_flags)?;
        }
        for (idx, chunk) in src.chunks_exact(PAGE_SIZE_4K).enumerate() {
            let va_u64 = offset
                .checked_add((idx * PAGE_SIZE_4K) as u64)
                .ok_or("proc_mig: mem offset overflow")?;
            let va = va_u64 as usize;
            let vpage = (va >> 12) as u64;
            let Some(desc) = desc_at_pages(&descs, vpage) else {
                return Err("proc_mig: mem write outside segments");
            };
            let leaf = leaf_for_dirty_flags(desc.seg_flags)?;
            let kind = kind_for_desc(&segments, va, desc.seg_flags);
            let old_rec = proc_guard.mapping_log.get(va);
            let pa = crate::proc::alloc_phys_page()?;
            write_frame(pa, chunk);
            let created = match crate::proc::pml4_map_user(pml4_pa, va, pa, leaf) {
                Ok(created) => created,
                Err(_) => {
                    crate::proc::free_phys_page(pa);
                    return Err("proc_mig: migration container map failed");
                }
            };
            for c in created.into_iter().flatten() {
                proc_guard.mapping_tables.push(c);
            }
            if proc_guard
                .mapping_log
                .insert(MappingRecord::at(va, pa as usize, kind))
                .is_err()
            {
                crate::proc::pml4_unmap_user(pml4_pa, va);
                crate::proc::free_phys_page(pa);
                return Err("proc_mig: mapping log insert failed");
            }
            let old_stage = proc_guard.mig_aead_stage.as_ref().and_then(|stage| {
                let node = LockNode::new();
                stage.lock(&node).take(vpage)
            });
            if let Some(old) = old_rec {
                if old.size == PAGE_SIZE_2M {
                    crate::proc::pml4_unmap_user_2m(pml4_pa, old.va);
                    if crate::proc::release_user_page(old.phys as u64) {
                        crate::proc::free_phys_block(old.phys as u64);
                    }
                } else if crate::proc::release_user_page(old.phys as u64) {
                    zeroize_and_free_page(old.phys as u64);
                }
            }
            if let Some(old) = old_stage {
                zeroize_and_free_page(old.frame_pa);
            }
        }
        Ok(src.len())
    }

    fn stage_aead_page(&self, pid: u64, rec: &AeadStageRecord) -> Result<()> {
        if rec.pkt_page_idx >= 64 {
            return Err("proc_mig: aead packet page index out of range");
        }
        let va_u64 = rec
            .vpage
            .checked_mul(PAGE_SIZE_4K as u64)
            .ok_or("proc_mig: aead vpage overflow")?;
        if va_u64 >= USTACKTOP as u64
            || va_u64
                .checked_add(PAGE_SIZE_4K as u64)
                .is_none_or(|end| end > USTACKTOP as u64)
        {
            return Err("proc_mig: aead stage outside user space");
        }
        let va = va_u64 as usize;
        let mutate_node = LockNode::new();
        let _mutate = MIG_MUTATE.lock(&mutate_node);
        let mut proc_guard = crate::proc::mig_proc_guard(pid)?;
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let Some(q) = table.procs.iter().flatten().find(|q| q.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            if q.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !q.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if q.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                return Err("proc_mig: migration container is not frozen");
            }
            if let Some(segments) = q.segments.as_ref()
                && !segments.covers(va, va + PAGE_SIZE_4K)
            {
                return Err("proc_mig: aead stage outside segments");
            }
        }
        let pa = crate::proc::alloc_phys_page()?;
        write_frame(pa, &rec.ciphertext);
        let stage = match proc_guard.mig_aead_stage.as_ref() {
            Some(stage) => Arc::clone(stage),
            None => {
                let stage = Arc::new(Lock::new("mig-aead-stage", AeadStageTable::new()));
                proc_guard.mig_aead_stage = Some(Arc::clone(&stage));
                stage
            }
        };
        let old_frame = {
            let node = LockNode::new();
            stage
                .lock(&node)
                .stage(StagedAeadPage { record: rec.clone(), frame_pa: pa })
        };
        let old_mapped = proc_guard.mapping_log.remove(va);
        if let Some(old) = old_mapped {
            crate::proc::pml4_unmap_user(proc_guard.pml4_pa, va);
            if old.size == PAGE_SIZE_2M {
                crate::proc::pml4_unmap_user_2m(proc_guard.pml4_pa, old.va);
                if crate::proc::release_user_page(old.phys as u64) {
                    crate::proc::free_phys_block(old.phys as u64);
                }
            } else if crate::proc::release_user_page(old.phys as u64) {
                zeroize_and_free_page(old.phys as u64);
            }
        }
        if let Some(old) = old_frame {
            zeroize_and_free_page(old);
        }
        Ok(())
    }

    fn commit_mig_container(&self, pid: u64) -> Result<()> {
        let mutate_node = LockNode::new();
        let _mutate = MIG_MUTATE.lock(&mutate_node);
        let mut enqueue = Vec::new();
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let (family, is_container, has_segments, state) =
                match table.procs.iter().flatten().find(|p| p.pid == pid) {
                    Some(target) => (
                        target.rfmem_family,
                        target.is_mig_container,
                        target.segments.is_some(),
                        target.state,
                    ),
                    None => return Err("proc_mig: no such process"),
                };
            if state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !is_container {
                return Err("proc_mig: not a migration container");
            }
            if !has_segments {
                return Err("proc_mig: migration container has no segments");
            }
            for p in table.procs.iter().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.frame.is_null() {
                    return Err("proc_mig: migration container thread has no user frame");
                }
                if p.blocked_in_kernel {
                    return Err("proc_mig: migration container thread is blocked in kernel");
                }
                if p.on_cpu.load(Ordering::Acquire) {
                    return Err("proc_mig: migration container is cpu-resident");
                }
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err("proc_mig: migration container is not frozen");
                }
                if p.state != ProcState::Blocked {
                    return Err("proc_mig: migration container is not parked");
                }
            }
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                p.is_mig_container = false;
                p.frozen.store(FROZEN_NONE, Ordering::Release);
                p.state = ProcState::Ready;
                enqueue.push(p.pid);
            }
        }
        for member_pid in enqueue {
            crate::proc::enqueue_ready(member_pid);
        }
        Ok(())
    }

    fn reap_frozen_group(&self, pid: u64) -> Result<()> {
        let mutate_node = LockNode::new();
        let mutate = MIG_MUTATE.lock(&mutate_node);
        let pids = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let Some(target) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            if target.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            let family = target.rfmem_family;
            let mut pids = Vec::new();
            for p in table.procs.iter().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err("proc_mig: process group is not frozen");
                }
                if p.on_cpu.load(Ordering::Acquire) {
                    return Err("proc_mig: process group has a cpu-resident member");
                }
                pids.push(p.pid);
            }
            for p in table.procs.iter_mut().flatten() {
                if pids.contains(&p.pid) {
                    p.state = ProcState::Moribund;
                }
            }
            pids
        };
        drop(mutate);
        for member_pid in pids {
            reap_one_member(member_pid)?;
        }
        Ok(())
    }

    fn capture_proc_snap(&self, pid: u64) -> Result<ProcSnapData> {
        let (
            threads,
            thread_ext,
            sec_flags,
            frozen,
            fd_group,
            pgrp,
            env_group,
            name,
            user,
            argv,
            cwd,
            root,
            share_fgrp,
            segments_layout,
        ) = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let (sec_flags, family) =
                match table.procs.iter().flatten().find(|p| p.pid == pid) {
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
                        (
                            proc_sec_flags(proc.privatemem, proc.no_legacy),
                            proc.rfmem_family,
                        )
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
            members.sort_unstable_by_key(|p| (p.pid != pid, p.pid));
            let identity = port::principal::for_snapshot(pid)?;
            for p in &members {
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err(SNAP_NOT_FROZEN);
                }
                if p.on_cpu.load(Ordering::Acquire) {
                    return Err("proc_mig: process group has a cpu-resident member");
                }
                if p.blocked_in_kernel {
                    return Err(ERR_BLOCKED);
                }
                port::principal::check_member(identity, p.pid, &p.user)?;
            }
            let mut threads = Vec::with_capacity(members.len());
            let mut thread_ext = Vec::with_capacity(members.len());
            for (slot, p) in members.iter().enumerate() {
                let (thread, meta) = capture_member_thread(slot, p)?;
                threads.push(thread);
                thread_ext.push(meta);
            }
            let Some(leader) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            let share_fgrp = members.len() > 1
                && members.iter().any(|p| {
                    p.pid != pid && Arc::ptr_eq(&p.fd_group, &leader.fd_group)
                });
            let extra_attached: Vec<AttachedSeg> = members
                .iter()
                .filter(|p| p.pid != pid)
                .filter_map(|p| p.segments.as_ref())
                .flat_map(|s| s.attached.iter().cloned())
                .collect();
            (
                threads,
                thread_ext,
                sec_flags,
                leader.frozen.load(Ordering::Acquire) != FROZEN_NONE,
                leader.fd_group.clone(),
                leader.pgrp.clone(),
                leader.env_group.clone(),
                leader.name.clone(),
                leader.user.clone(),
                leader.argv.clone(),
                leader.dot.as_ref().map(|c| c.path.clone()).unwrap_or_default(),
                leader.slash.as_ref().map(|c| c.path.clone()).unwrap_or_default(),
                share_fgrp,
                capture_segments_layout(leader, &extra_attached)?,
            )
        };

        let mut ns_mounts = Vec::new();
        let mut mount_points = BTreeMap::new();
        let noattach = {
            let node = LockNode::new();
            let guard = pgrp.lock(&node);
            let noattach = guard.noattach();
            for (slot, rec) in guard.detailed_mount_snapshot().into_iter().enumerate() {
                let Ok(mount_slot) = u32::try_from(slot) else { break };
                let flags = (rec.flags & (NS_FLAG_ORDER_MASK | NS_FLAG_MCREATE | NS_FLAG_MCACHE | NS_FLAG_MESH_SOFT))
                    | ((rec.kind.as_u8() as u16) << NS_FLAG_KIND_SHIFT);
                mount_points.insert(mount_slot, rec.mount_point.clone());
                ns_mounts.push(NsMountEntry {
                    mount_slot,
                    flags,
                    spec: rec.spec,
                    mount_point: rec.mount_point,
                });
            }
            noattach
        };

        let captured = capture_fds(&fd_group, share_fgrp, &mount_points)?;
        let env = {
            let node = LockNode::new();
            let guard = env_group.lock(&node);
            guard
                .entries()
                .iter()
                .map(|e| (e.name.clone(), e.value.clone()))
                .collect()
        };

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
            fd_aux: captured.fd_aux,
            pipes: captured.pipes,
        };
        Ok(ProcSnapData {
            arch: MigArch::X86_64,
            pid: u32::try_from(pid).map_err(|_| "proc_mig: pid out of range")?,
            sec_flags,
            frozen,
            threads,
            fds: captured.fds,
            ns_mounts,
            ext: Some(ext),
        })
    }

    fn restore_proc_snap(
        &self,
        pid: u64,
        snap: &ProcSnapData,
        principal: Option<port::principal::Principal>,
        login_bytes: Option<&[u8]>,
    ) -> Result<()> {
        let mutate_node = LockNode::new();
        let _mutate = MIG_MUTATE.lock(&mutate_node);
        let mut leader = crate::proc::mig_proc_guard(pid)?;
        if leader.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if !leader.is_mig_container {
            return Err("proc_mig: not a migration container");
        }
        if leader.frozen.load(Ordering::Acquire) == FROZEN_NONE {
            return Err("proc_mig: migration container is not frozen");
        }
        if snap.arch != MigArch::X86_64 {
            return Err("proc_mig: snapshot architecture mismatch");
        }
        if snap.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
            return Err(NON_MIGRATABLE);
        }
        leader.no_legacy = snap.sec_flags & PROC_SEC_RFNOLEGACY != 0;
        let mut bound_principal = false;
        let mut spawned = Vec::new();
        let result = restore_inner(
            &mut leader,
            pid,
            snap,
            principal,
            login_bytes,
            &mut bound_principal,
            &mut spawned,
        );
        if let Err(err) = result {
            abort_spawned_siblings(&spawned);
            if bound_principal {
                port::principal::exit(pid);
            }
            return Err(err);
        }
        Ok(())
    }
}

/// The Plan 9 device letter of a dev table index (the fd record's
/// local-synthetic tag).
fn dev_letter(dev: usize) -> u8 {
    match dev {
        port::dat::DEV_ROOT => b'/',
        port::dat::DEV_CONS => b'c',
        port::dat::DEV_PROC => b'p',
        port::dat::DEV_ENV => b'e',
        port::dat::DEV_PIPE => b'|',
        port::dat::DEV_DUP => b'd',
        port::dat::DEV_SRV => b's',
        port::dat::DEV_MNT => b'M',
        port::dat::DEV_ETHER => b'l',
        port::dat::DEV_IP => b'I',
        port::dat::DEV_SD => b'S',
        port::dat::DEV_MESH => b'm',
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

fn reap_one_member(pid: u64) -> Result<()> {
    let mut p = crate::proc::mig_proc_guard(pid)?;
    if crate::proc::rfmem_leave(&mut p) {
        crate::proc::rfmem_wait_arms();
    }
    crate::sharedseg::wait_ops_idle_for_segments(p.segments.as_ref());
    let cache = crate::pagealloc::page_cache();
    let pml4_pa = p.pml4_pa;
    let rmap_slot = p.rmap_slot();
    if let Some(cache) = cache {
        cache.remove_proc_rmaps(rmap_slot);
    }
    port::pager_bridge::unregister_process(p.pid);
    if let Some(stage) = p.mig_aead_stage.take() {
        let frames = {
            let node = LockNode::new();
            let mut guard = stage.lock(&node);
            guard.drain_all()
        };
        for pa in frames {
            zeroize_and_free_page(pa);
        }
    }
    let image_id = p.text_source.as_ref().map(|source| source.image_id);
    let exec_gen = p.exec_gen;
    let member_pid = p.pid;
    let segments = p.segments.clone();
    let records = p.mapping_log.take();
    records.for_each(|rec| {
        if rec.size == PAGE_SIZE_2M {
            crate::proc::pml4_unmap_user_2m(pml4_pa, rec.va);
            let cached = match (cache, image_id, segments.as_ref()) {
                (Some(cache), Some(image_id), Some(segments)) => segments
                    .page_key(image_id, member_pid, exec_gen, &rec)
                    .and_then(|key| cache.lookup(key))
                    .is_some_and(|page| page.pa.addr() == rec.phys as u64),
                _ => false,
            };
            if !cached && crate::proc::release_user_page(rec.phys as u64) {
                crate::proc::free_phys_block(rec.phys as u64);
            }
            return;
        }
        crate::proc::pml4_unmap_user(pml4_pa, rec.va);
        let cached = match (cache, image_id, segments.as_ref()) {
            (Some(cache), Some(image_id), Some(segments)) => segments
                .page_key(image_id, member_pid, exec_gen, &rec)
                .and_then(|key| cache.lookup(key))
                .is_some_and(|page| page.pa.addr() == rec.phys as u64),
            _ => false,
        };
        if !cached && crate::proc::release_user_page(rec.phys as u64) {
            zeroize_and_free_page(rec.phys as u64);
        }
    });
    drop(records);
    crate::proc::unlink_user_half(pml4_pa);
    for pa in core::mem::take(&mut p.mapping_tables) {
        zeroize_and_free_page(pa);
    }
    let shared: Vec<_> = segments
        .iter()
        .flat_map(|s| s.attached.iter())
        .filter_map(|segment| segment.segment)
        .collect();
    p.segments = None;
    p.text_source = None;
    p.stack_shared = false;
    for id in shared {
        crate::sharedseg::release(id);
    }
    crate::proc::release_fd_group(
        &mut p.fd_group,
        crate::proc::empty_fdgroup(),
        port::namec::close_chan,
    );
    crate::proc::rendez_remove(&mut p);
    if let Some(c) = p.slash.take() {
        port::namec::close_chan(&c);
    }
    if let Some(c) = p.dot.take() {
        port::namec::close_chan(&c);
    }
    crate::proc::sweep_husk_payloads(&mut p);
    port::principal::exit(p.pid);
    let slot = p.table_slot;
    crate::swap_arch::release_proc_spaces(&mut p);
    p.free_root_table_and_kstack();
    crate::proc::free_dead_slot(slot, member_pid);
    Ok(())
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

fn wait_for_group_off_cpu(pid: u64) -> Result<bool> {
    let start_ticks = port::smp::ticks();
    let mut spins = 0u64;
    loop {
        let mut wake = Vec::new();
        let mut parked = true;
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let Some(target) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            let family = target.rfmem_family;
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
                    if p.state == ProcState::Blocked
                        && (p.sleep_until != 0 || p.cons_waiting)
                        && !p.freeze_interrupt.load(Ordering::Acquire)
                    {
                        p.freeze_interrupt.store(true, Ordering::Release);
                        p.wake_pending.store(true, Ordering::Release);
                        p.state = ProcState::Ready;
                        wake.push(p.pid);
                    }
                }
            }
        }
        for wake_pid in wake {
            crate::proc::enqueue_ready(wake_pid);
        }
        if parked {
            return Ok(true);
        }
        let timed_out = spins >= QUIESCE_SPINS
            || port::smp::ticks().saturating_sub(start_ticks) >= QUIESCE_DEADLINE_TICKS;
        if timed_out {
            return Ok(false);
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
// Host tests: the PTE walk, clears + fence, security flags, descriptors
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::PTE_PS;
    use core::cell::Cell;

    /// A mock leaf table: one atomic word per page, with the x86_64 PTE
    /// bit discipline the walk reads.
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

        fn clear_dirty(&self, va: usize, _size: usize) -> bool {
            let vpage = (va >> 12) as u64;
            let Some((_, word, _)) = self.words.iter().find(|(p, _, _)| *p == vpage) else {
                return false;
            };
            let prev = word.fetch_and(!PTE_D, Ordering::AcqRel);
            prev & (PTE_P | PTE_D) == PTE_P | PTE_D
        }
    }

    fn dirty_page() -> u64 {
        PTE_P | PTE_WRITABLE | PTE_D
    }

    fn clean_page() -> u64 {
        PTE_P | PTE_WRITABLE
    }

    /// Clean pages are skipped and writable dirty pages report their
    /// exact `vaddr >> 12` VPNs; a read-only (text) leaf is never dirty
    /// and an absent leaf reports nothing.
    #[test]
    fn dirty_harvest_reports_exact_vpns_and_skips_clean_pages() {
        let leaves = MockLeaves::new(&[
            (0x40_2000 >> 12, dirty_page(), 4096),
            (0x40_3000 >> 12, clean_page(), 4096),
            (0x40_4000 >> 12, PTE_P | PTE_D, 4096), // text: read-only
        ]);
        let pages = [
            (0x40_2000 >> 12, 4096, true),
            (0x40_3000 >> 12, 4096, true),
            (0x40_4000 >> 12, 4096, true),
            (0x40_5000 >> 12, 4096, true),
        ];
        let mut fences = 0;
        let harvest = harvest_and_fence(&leaves, &pages, false, || fences += 1);
        assert_eq!(harvest.dirty, vec![0x40_2000 >> 12]);
        assert!(!harvest.cleared);
        assert_eq!(fences, 0, "a read-only harvest takes no shootdown");
    }

    /// `clear == true` clears the hardware bit and runs the fence AFTER
    /// the clear, before returning.
    #[test]
    fn dirty_clear_clears_bits_then_fences_before_returning() {
        let leaves = MockLeaves::new(&[
            (0x40_2000 >> 12, dirty_page(), 4096),
            (0x40_3000 >> 12, clean_page(), 4096),
        ]);
        let pages = [(0x40_2000 >> 12, 4096, true), (0x40_3000 >> 12, 4096, true)];
        let fenced = Cell::new(false);
        let harvest = harvest_and_fence(&leaves, &pages, true, || {
            fenced.set(true);
            assert_eq!(leaves.word(0x40_2000 >> 12) & PTE_D, 0, "clear precedes the fence");
        });
        assert_eq!(harvest.dirty, vec![0x40_2000 >> 12]);
        assert!(harvest.cleared);
        assert!(fenced.get(), "the synchronous shootdown ran before the return");
        assert_eq!(leaves.word(0x40_3000 >> 12) & PTE_D, 0);
    }

    /// A 2 MiB leaf reports every 4 KiB page of the block and clears the
    /// PDE's dirty bit in one atomic RMW.
    #[test]
    fn dirty_2m_leaf_reports_the_block_and_clears_its_pde() {
        let base = 0x40_0000u64 >> 12;
        let leaves =
            MockLeaves::new(&[(base, PTE_P | PTE_WRITABLE | PTE_D | PTE_PS, PAGE_SIZE_2M)]);
        let pages = [(base, PAGE_SIZE_2M, true)];
        let mut fences = 0;
        let harvest = harvest_and_fence(&leaves, &pages, true, || fences += 1);
        assert_eq!(harvest.dirty.len(), 512);
        assert_eq!(harvest.dirty[0], base);
        assert_eq!(harvest.dirty[511], base + 511);
        assert_eq!(leaves.word(base) & PTE_D, 0);
        assert_eq!(fences, 1);
    }

    /// `private` propagates `PROC_SEC_PRIVATE | PROC_SEC_NOSWAP` into the
    /// snapshot, and `encode_proc_snap` refuses factotum fail-closed.
    #[test]
    fn private_flags_propagate_and_the_snapshot_encoder_refuses_factotum() {
        let flags = proc_sec_flags(true, true);
        assert_eq!(
            flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP),
            PROC_SEC_PRIVATE | PROC_SEC_NOSWAP
        );
        assert_ne!(flags & PROC_SEC_RFNOLEGACY, 0);

        let snap = ProcSnapData {
            arch: MigArch::X86_64,
            pid: 7,
            sec_flags: flags,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
            fds: Vec::new(),
            ns_mounts: Vec::new(),
            ext: None,
        };
        let err = port::proc_mig::encode_proc_snap(&snap).unwrap_err();
        assert_eq!(err, NON_MIGRATABLE);

        let open = ProcSnapData { sec_flags: proc_sec_flags(false, false), ..snap };
        assert!(port::proc_mig::encode_proc_snap(&open).is_ok());
    }

    /// The descriptor table is sorted, non-overlapping, and marks the
    /// read-only executable page `READ|EXEC` Immutable while the
    /// writable data/heap/stack runs stay separate and writable.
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

        let text = descs
            .iter()
            .find(|d| d.base_page == (base as u64 >> 12))
            .expect("the text page has a descriptor");
        assert_eq!(text.seg_flags, SEG_FLAG_READ | SEG_FLAG_EXEC);
        assert_eq!(text.volatility, VolatilityClass::Immutable);
        assert_eq!(text.page_count, 1);
        for d in &descs {
            if d.seg_flags & SEG_FLAG_EXEC != 0 {
                assert_eq!(d.seg_flags & SEG_FLAG_WRITE, 0, "W^X: text is not writable");
            }
        }
        for pair in descs.windows(2) {
            assert!(pair[0].base_page + pair[0].page_count <= pair[1].base_page);
        }
        assert!(descs.iter().any(|d| d.base_page == ((base as u64 + 0x2000) >> 12)
            && d.seg_flags == SEG_FLAG_READ | SEG_FLAG_WRITE));
        assert!(descs.iter().any(|d| d.base_page >= ((base as u64 + 0x3000) >> 12)
            && d.seg_flags == SEG_FLAG_READ | SEG_FLAG_WRITE));
    }

    fn text_data_layout() -> MigSegmentsLayout {
        MigSegmentsLayout {
            segments: vec![
                DirtySegmentDesc {
                    base_page: 0x20_0000 >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC,
                    volatility: VolatilityClass::Immutable,
                    backing_score: [0; 32],
                },
                DirtySegmentDesc {
                    base_page: 0x30_0000 >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                    volatility: VolatilityClass::Volatile,
                    backing_score: [0; 32],
                },
            ],
            heap: (0, 0),
            stack: (0, 0),
            tos: (0, 0),
            entry: 0x20_0000,
        }
    }

    fn proc_table_find<R>(pid: u64, f: impl FnOnce(&mut Proc) -> R) -> R {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let p = table.procs.iter_mut().flatten().find(|p| p.pid == pid).expect("proc resident");
        f(p)
    }

    fn retire_plain_proc(mut guard: crate::proc::ProcGuard) {
        let pid = guard.pid;
        crate::proc::release_fd_group(
            &mut guard.fd_group,
            crate::proc::empty_fdgroup(),
            port::namec::close_chan,
        );
        guard.free_user_mappings();
        guard.state = ProcState::Moribund;
        let entry = guard.take_reap_record();
        drop(guard);
        crate::proc::free_phys_page(entry.pml4_pa);
        if entry.kstack_pa != 0 {
            crate::kstack::free(entry.kstack_pa);
        }
        crate::proc::free_dead_slot(entry.slot, pid);
    }

    #[test]
    fn wx_leaf_flags_are_strict() {
        let text = leaf_for_dirty_flags(SEG_FLAG_READ | SEG_FLAG_EXEC).expect("text leaf");
        assert_eq!(text & (PTE_P | 1 << 2), PTE_P | 1 << 2);
        assert_eq!(text & 1 << 1, 0, "text is never writable");
        assert_eq!(text & (1 << 63), 0, "text is executable, not NX");

        let ro = leaf_for_dirty_flags(SEG_FLAG_READ).expect("rodata leaf");
        assert_eq!(ro & 1 << 1, 0);
        assert_ne!(ro & (1 << 63), 0, "read-only data is NX");

        let rw = leaf_for_dirty_flags(SEG_FLAG_READ | SEG_FLAG_WRITE).expect("data leaf");
        assert_ne!(rw & 1 << 1, 0);
        assert_ne!(rw & (1 << 63), 0, "writable segments set PTE_NX");
        assert_eq!(rw & (PTE_P | 1 << 2), PTE_P | 1 << 2);

        assert!(leaf_for_dirty_flags(SEG_FLAG_READ | SEG_FLAG_WRITE | SEG_FLAG_EXEC).is_err());
        assert!(leaf_for_dirty_flags(SEG_FLAG_EXEC).is_err());
        assert!(leaf_for_dirty_flags(0).is_err());
        assert!(leaf_for_dirty_flags(SEG_FLAG_WRITE).is_err());
    }

    #[test]
    fn write_proc_mem_overwrite_releases_superseded_frame() {
        let before = crate::proc::frames_outstanding();
        let hooks = Hooks;
        let pid = hooks.create_mig_container().expect("container");
        hooks.install_mig_segments(pid, &text_data_layout()).expect("segments");
        let src1 = vec![0x11u8; PAGE_SIZE_4K];
        let src2 = vec![0x22u8; PAGE_SIZE_4K];
        assert_eq!(hooks.write_proc_mem(pid, 0x30_0000, &src1).expect("first write"), PAGE_SIZE_4K);
        let pa1 = proc_table_find(pid, |p| {
            p.mapping_log.get(0x30_0000).expect("mapped").phys as u64
        });
        let after_first = crate::proc::frames_outstanding();
        let mut got = vec![0u8; PAGE_SIZE_4K];
        hooks.read_proc_mem(pid, 0x30_0000, &mut got).expect("read first");
        assert!(got.iter().all(|&b| b == 0x11));

        assert_eq!(hooks.write_proc_mem(pid, 0x30_0000, &src2).expect("overwrite"), PAGE_SIZE_4K);
        let pa2 = proc_table_find(pid, |p| {
            p.mapping_log.get(0x30_0000).expect("remapped").phys as u64
        });
        assert_ne!(pa1, pa2, "a fresh frame replaces the pre-copy frame");
        assert_eq!(crate::proc::frames_outstanding(), after_first, "superseded frame released");
        got.fill(0);
        hooks.read_proc_mem(pid, 0x30_0000, &mut got).expect("read second");
        assert!(got.iter().all(|&b| b == 0x22));

        hooks.reap_frozen_group(pid).expect("reap container");
        assert_eq!(crate::proc::frames_outstanding(), before, "zero leaks after reap");
    }

    #[test]
    fn stage_aead_page_overwrite_releases_superseded_frame() {
        let before = crate::proc::frames_outstanding();
        let hooks = Hooks;
        let pid = hooks.create_mig_container().expect("container");
        hooks.install_mig_segments(pid, &text_data_layout()).expect("segments");
        let rec = AeadStageRecord {
            vpage: 0x300,
            session_id: 7,
            key_gen: 1,
            seq_nonce: 9,
            pkt_page_idx: 0,
            round: 1,
            ciphertext: [0x33; PAGE_SIZE_4K],
        };
        hooks.stage_aead_page(pid, &rec).expect("stage round 1");
        let after_first = crate::proc::frames_outstanding();
        let rec2 = AeadStageRecord { round: 2, ciphertext: [0x44; PAGE_SIZE_4K], ..rec };
        hooks.stage_aead_page(pid, &rec2).expect("stage round 2");
        assert_eq!(
            crate::proc::frames_outstanding(),
            after_first,
            "overwritten staged ciphertext frame released"
        );
        hooks.reap_frozen_group(pid).expect("reap container");
        assert_eq!(crate::proc::frames_outstanding(), before, "staged frame drained");
    }

    #[test]
    fn force_user_return_strips_ring0_state_from_snapshot_ureg() {
        let mut raw = [0u8; UREG_BYTES];
        raw[144..152].copy_from_slice(&0x40_0000u64.to_le_bytes());
        raw[152..160].copy_from_slice(&0x8u64.to_le_bytes());
        raw[160..168].copy_from_slice(&((3u64 << 12) | 0x2).to_le_bytes());
        raw[168..176].copy_from_slice(&0x7fff_ff00u64.to_le_bytes());
        raw[176..184].copy_from_slice(&0x10u64.to_le_bytes());
        raw[120..122].copy_from_slice(&0x10u16.to_le_bytes());
        let mut frame = Ureg::zeroed();
        frame.restore_from_saved(&raw);
        frame.force_user_return();
        assert_eq!(frame.cs, crate::trap::USER_TEXT_SEL as u64);
        assert_eq!(frame.ss, crate::trap::USER_DATA_SEL as u64);
        assert_eq!(frame.flags & (3 << 12), 0, "IOPL cleared");
        assert_ne!(frame.flags & 0x200, 0, "IF set");
        assert_eq!(frame.ds, crate::trap::USER_DATA_SEL);
        assert!(frame.pc < USTACKTOP as u64);
        assert!(frame.sp < USTACKTOP as u64);

        let mut bad = Ureg::zeroed();
        let mut raw = [0u8; UREG_BYTES];
        raw[144..152].copy_from_slice(&0xffff_8000_0000_1234u64.to_le_bytes());
        raw[168..176].copy_from_slice(&(USTACKTOP as u64).to_le_bytes());
        bad.restore_from_saved(&raw);
        bad.force_user_return();
        assert!(bad.pc >= USTACKTOP as u64 || !Ureg::is_canonical_user_va(bad.pc));
        assert!(!Ureg::is_canonical_user_va(bad.sp) || bad.sp >= USTACKTOP as u64);
    }

    #[test]
    fn mxcsr_sanitization_prevents_gp_on_restored_fpstate() {
        let mut state = FpState::DEFAULT;
        state.area[24..28].copy_from_slice(&0xffff_1234u32.to_le_bytes());
        state.area[512..520].copy_from_slice(&u64::MAX.to_le_bytes());
        state.area[520..528].copy_from_slice(&0xdead_beefu64.to_le_bytes());
        state.area[528..532].copy_from_slice(&[1, 2, 3, 4]);
        sanitize_fp_state(&mut state.area);
        let mxcsr = u32::from_le_bytes(state.area[24..28].try_into().unwrap());
        assert_eq!(mxcsr, 0x1234, "reserved high MXCSR bits are cleared");
        let bv = u64::from_le_bytes(state.area[512..520].try_into().unwrap());
        assert_eq!(bv & !0x7, 0, "unsupported xstate_bv bits are cleared");
        assert!(state.area[520..576].iter().all(|&b| b == 0));
    }

    #[test]
    fn tos_cyclefreq_restamp_preserves_tls_and_user_bytes() {
        let mut page = [0u8; TOS_PAGE_BYTES];
        for (i, b) in page.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(11).wrapping_add(3);
        }
        let tls = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        page[TOS_PAGE_BYTES - 8..].copy_from_slice(&tls);
        let original = page;
        let hz = 0x1234_5678_9abc_def0u64;
        restamp_tos_cyclefreq(&mut page, hz).expect("restamp");
        let off = tos_cyclefreq_offset();
        assert_eq!(&page[off..off + 8], &hz.to_le_bytes());
        for i in 0..TOS_PAGE_BYTES {
            if !(off..off + 8).contains(&i) {
                assert_eq!(page[i], original[i], "byte {i:#x} untouched");
            }
        }
        assert_eq!(&page[TOS_PAGE_BYTES - 8..], &tls, "TLS bytes preserved");
    }

    #[test]
    fn capture_rejects_blocked_in_kernel_member() {
        let hooks = Hooks;
        let pid = hooks.create_mig_container().expect("container");
        proc_table_find(pid, |p| {
            p.blocked_in_kernel = true;
        });
        let err = hooks.capture_proc_snap(pid).expect_err("blocked member fails closed");
        assert!(err.contains("blocked"), "unexpected error: {err}");
        proc_table_find(pid, |p| {
            p.blocked_in_kernel = false;
        });
        hooks.reap_frozen_group(pid).expect("reap container");
    }

    #[test]
    fn mig_container_commit_and_reap_state_guards() {
        let hooks = Hooks;
        let plain = crate::proc::new_user_proc("mig-guard-plain").expect("plain proc");
        let plain_pid = plain.pid;
        assert!(hooks.commit_mig_container(plain_pid).is_err(), "commit refuses non-container");
        assert!(hooks.reap_frozen_group(plain_pid).is_err(), "reap refuses unfrozen process");
        retire_plain_proc(plain);

        let pid = hooks.create_mig_container().expect("container");
        assert!(hooks.commit_mig_container(pid).is_err(), "commit refuses missing segments");
        let mut bad = text_data_layout();
        bad.segments[0].base_page = (crate::exec::USTACKTOP as u64) >> 12;
        assert!(hooks.install_mig_segments(pid, &bad).is_err(), "segment past USTACKTOP refused");
        hooks.install_mig_segments(pid, &text_data_layout()).expect("segments");
        assert!(hooks.commit_mig_container(pid).is_err(), "commit refuses null frame");

        let mut frame = crate::dat::Ureg::zeroed();
        let frame_ptr = &mut frame as *mut crate::dat::Ureg;
        proc_table_find(pid, |p| p.frame = frame_ptr);
        assert!(hooks.commit_mig_container(pid).is_ok(), "complete container commits");
        proc_table_find(pid, |p| {
            assert!(!p.is_mig_container);
            assert_eq!(p.frozen.load(Ordering::Acquire), FROZEN_NONE);
            assert_eq!(p.state, ProcState::Ready);
            p.frozen.store(FROZEN_PARKED, Ordering::Release);
            p.on_cpu.store(true, Ordering::Release);
        });
        assert!(hooks.reap_frozen_group(pid).is_err(), "reap refuses cpu-resident member");
        proc_table_find(pid, |p| p.on_cpu.store(false, Ordering::Release));
        hooks.reap_frozen_group(pid).expect("reap frozen member");
    }
}
