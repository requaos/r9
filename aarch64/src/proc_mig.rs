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
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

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

use crate::fpu::FpState;
use crate::proc::{MappingRecord, PROC_TABLE, Proc, ProcState, SegKind, Segments};
use crate::trap::UREG_SIZE;
use crate::vm::{Entry, PageSize};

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
}
