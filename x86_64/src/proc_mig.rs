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
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use port::Result;
use port::attach::{round_down_page, round_up_page};
use port::mcslock::LockNode;
use port::mem::PAGE_SIZE_2M;
use port::migration_wire::{
    DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFNOLEGACY,
    SEG_FLAG_EXEC, SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE, SnapFdPayload, SnapFdRecord,
    VolatilityClass,
};
use port::proc_mig::{
    NON_MIGRATABLE, NsMountEntry, ProcDirtyData, ProcMigHooks, ProcSnapData, ProcSnapThread,
    SNAP_NOT_FROZEN,
};

use crate::dat::Ureg;
use crate::fpu::FpState;
use crate::proc::{MappingRecord, PROC_TABLE, PTE_D, PTE_P, Proc, ProcState, SegKind, Segments};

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
        {
            let mut table = PROC_TABLE.lock(&node);
            let (family, state) = match table.procs.iter().flatten().find(|p| p.pid == pid) {
                Some(target) => (target.rfmem_family, target.state),
                None => return Err("proc_mig: no such process"),
            };
            if state == ProcState::Moribund {
                return Err("proc_mig: no such process");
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
                    ProcState::Blocked => p.frozen.store(FROZEN_IDLE, Ordering::Release),
                    ProcState::Moribund => {}
                }
            }
        }
        kick_frozen_group(pid)?;
        wait_for_group_off_cpu(pid)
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
            let table = PROC_TABLE.lock(&node);
            let Some(target) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            let family = target.rfmem_family;
            let mut parked = true;
            for p in table.procs.iter().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.state == ProcState::Running || p.on_cpu.load(Ordering::Acquire) {
                    parked = false;
                    break;
                }
            }
            if parked {
                return Ok(());
            }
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
}
