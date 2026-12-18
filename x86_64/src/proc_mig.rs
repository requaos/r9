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
//! Every raw page-table access lives behind [`leaf_at`] and the two
//! `unsafe` blocks in [`capture_threads`] / [`Hooks::capture_proc_snap`],
//! each with its `// SAFETY:` comment and its `UNSAFE-AUDIT.md` row.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use port::Result;
use port::attach::{AttachedSeg, MAX_ATTACHED, round_down_page, round_up_page};
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, VirtRange};
use port::migration_wire::{
    DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFNOLEGACY,
    SEG_FLAG_EXEC, SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord,
    VolatilityClass, validate_dirty_segment_set,
};
use port::proc_mig::{
    AeadStageRecord, MigSegmentsLayout, NON_MIGRATABLE, NsMountEntry, ProcDirtyData, ProcMigHooks,
    ProcSnapData, ProcSnapThread, SNAP_NOT_FROZEN,
};

use crate::dat::Ureg;
use crate::exec::USTACKTOP;
use crate::fpu::FpState;
use crate::proc::{
    MappingRecord, PROC_TABLE, PTE_D, PTE_P, PTE_USER_DATA, PTE_USER_TEXT, Proc, ProcState,
    SegKind, Segments,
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
        if proc.pml4_pa == 0 {
            return Err("proc_mig: process has no user address space");
        }
        let mut cleared = false;
        if enabled {
            let pages = mapped_pages(proc);
            let leaves = PteLeaves { proc };
            for &(vpage, _, _) in &pages {
                if leaves.clear_dirty((vpage as usize) << 12, 0) {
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
                        if p.blocked_in_kernel && p.sleep_until != 0 {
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
            arch: MigArch::X86_64,
            pid: u32::try_from(pid).map_err(|_| "proc_mig: pid out of range")?,
            sec_flags,
            frozen,
            threads,
            fds,
            ns_mounts,
            ext: None,
        })
    }
}

/// Read every parked member's opaque thread image: the saved `Ureg`,
/// the parked FPU state and the thread's stack bounds.
fn capture_threads(members: &[&Proc]) -> Vec<ProcSnapThread> {
    let mut out = Vec::with_capacity(members.len());
    for (slot, proc) in members.iter().enumerate() {
        let mut regs = vec![0u8; UREG_BYTES + FPU_BYTES];
        if !proc.frame.is_null() {
            // SAFETY: `frame` names the saved `Ureg` at the top of this
            // proc's live kernel stack (or its syscall-stashed frame).
            // The caller holds PROC_TABLE and the group is frozen, so the
            // owning CPU has left the stack: the 184 bytes are stable for
            // the copy.  Audited in UNSAFE-AUDIT.md.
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
        out.push(ProcSnapThread { slot: slot as u32, regs, stack });
    }
    out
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
                        && p.sleep_until != 0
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
