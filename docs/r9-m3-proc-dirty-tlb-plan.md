# Phase M.3: `#p` Dirty-Page Tracking, `RFMEM` Thread-Group Freeze & Symmetric `x86_64` / `aarch64` SMP TLB Shootdown

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.3 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:**
  * **Phase M.1:** `port/src/devvirtioport.rs` + `sys/src/cmd/r9-cc/` (out-of-band SMP QEMU control)
  * **Phase M.2:** `port/src/migration_wire.rs` (`DirtyMapHeader`, `DirtySegmentDesc`, `RoaringContainerHdr`, `ProcSnapHeader`, `SnapFdRecord`)
  * Existing `ds/` (`RoaringBitmap`, `aead_pager.rs`), `port/src/devproc.rs` (`#p`), and `{x86_64,aarch64}/src/mmu.rs`
* **Unlocks:**
  * **Phase M.5:** `migd` iterative pre-copy & stop-and-copy RAM streaming over `9P2000.aead` `MeshLane::BulkPage`
  * **Phase M.6 / M.7:** Synchronized `#G` (`r9-venus` `SG_SHARED` ring) and `#V` (`r9SL` 4 GB `SG_SHARED` guest RAM) process freeze cutover
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, zero `ptrace`/`ioctl`, `#![no_std]` + `#![forbid(unsafe_code)]` in `port/` & `ds/`, symmetric `x86_64` + `aarch64` MMU parity with `riscv64` stubbed `Enodev`, 1:1 `UNSAFE-AUDIT.md` lockstep for arch MMU/IPI `unsafe` blocks, **owner diff review required on `port/src/devproc.rs` & `port/src/proc_mig.rs`**)

---

## 1. Architectural Scope & Problem Statement

In POSIX operating systems (e.g., Linux CRIU), checkpointing and pre-copying a running multi-threaded process requires parasitic `ptrace` code injection, `/proc/<pid>/pagemap` + `soft-dirty` page table walks, `userfaultfd`, and dozens of bespoke `prctl` syscalls.

In **Plan r9**, `#p` (`/proc/<pid>/...`) already projects process control, virtual memory segments, file descriptors, and namespaces as synthetic files. To support iterative pre-copy and sub-15ms stop-and-copy live migration across `x86_64` and `aarch64` SMP nodes **with zero new syscalls**, Phase M.3 closes three kernel gaps cleanly:

1. **Hardware Dirty-Bit Harvesting Synchronized with Synchronous Per-`Mm` SMP TLB Shootdowns:**
   * A CPU core caching a writable TLB entry with the hardware Dirty bit already set (`x86_64` PTE bit 6 `D=1`; `aarch64` AF/DBM software-dirty state `AP[2]=0`) can continue mutating a page in L1/L2 without triggering a page-table walk or page fault!
   * Simply clearing PTE dirty/writable bits in RAM without waiting for remote cores active in `Mm.active_cpus_mask` to flush their TLBs creates a **silent data-corruption race**: a remote CPU writes through its stale writable TLB entry *after* `migd` reads the page, and the mutation is never recorded in the next dirty pass.
   * Deferred epoch-based TLB reclamation remains strictly limited to clean pageout reclamation; **`/proc/<pid>/dirty` mandates a synchronous, ACK-counted per-`Mm` IPI barrier** before returning the `DirtyMapHeader` buffer (or before reading final pages under `Frozen`).
2. **Coordinated `RFMEM` / `RFSTACK` Thread-Group Quiescence (`trackdirty freeze` / `thaw`):**
   * Native Rust `libstd_r9` applications (`r9-gpui`, `acme`, `r9-infer`, `user/r9sl`) spawn OS threads via `rfork(RFPROC | RFMEM | RFSTACK)`.
   * Freezing a single `pid` is insufficient; `trackdirty freeze` atomically transitions every sibling `Proc` sharing the target `Mm` to a safe syscall-return / trap-return rendezvous boundary (`ProcMigState::Frozen`), ensuring no kernel lock is held while frozen and allowing instant zero-loss rollback via `trackdirty thaw`.
3. **Symmetric `x86_64` and `aarch64` Hardware Dirty Tracking Semantics:**
   * **`x86_64`:** Hardware natively sets PTE Bit 6 (`PTE_DIRTY = 1 << 6`) on first write. Clearing `PTE_DIRTY` + synchronous `invlpg` / `INVPCID` IPI forces the CPU microarchitecture to re-walk and set `PTE_DIRTY` on subsequent writes with zero `#PF` overhead.
   * **`aarch64`:** To work identically across **all** ARMv8.0-A (`QEMU virt` default Cortex-A57/A72) and ARMv8.1+ (`FEAT_HAFDBS` Hardware Dirty Bit Management) cores without split behavior, `aarch64/src/mmu.rs` uses the canonical **Software-Tracked DBM + Hardware Write-Protect (`PTE_SW_WRITE_CAP` bit 55 + `AP[2]` RO)** discipline:
     * When `trackdirty` clears dirty state on a writable page, `aarch64` clears software `PTE_SW_DIRTY` (bit 56) and sets `AP[2] = 1` (Read-Only) while keeping `PTE_SW_WRITE_CAP` (bit 55) asserted, followed by `TLBI VAE1IS` + `DSB ISH`.
     * On first subsequent store, the Data Abort handler sees `PTE_SW_WRITE_CAP == 1`, atomically flips `AP[2] = 0` (Read-Write) + `PTE_SW_DIRTY = 1` in $O(1)$ lock-free CAS without entering the heavy demand pager, and resumes via `ERET`! (When `ID_AA64MMFR1_EL1.HAFDBS == 2` is detected at boot, `TCR_EL1.HD` accelerates this in hardware transparently behind the exact same `ArchMmuDirtyOps` trait.)

```text
====================================================================================================
              PHASE M.3 ITERATIVE DIRTY HARVEST & SMP SHOOTDOWN TIMELINE (-smp N)
====================================================================================================

  CPU 0 (migd reading /proc/<pid>/dirty)                CPU 1..N (Mutator threads in same Mm)
  ──────────────────────────────────────                ─────────────────────────────────────
  1. Acquire Mm.dirty_lock (or Frozen)                  Running user stores at VA 0x40_2000...
  2. Walk mutable segments (DATA/BSS/STACK/SHARED):
     • Skip SEG_FLAG_VENTI_BACKED (Immutable CAS!)
     • Test & clear hardware PTE dirty state
       - x86_64:  atomic clear PTE_DIRTY (bit 6)
       - aarch64: set AP[2]=RO, clear PTE_SW_DIRTY
     • Record dirty (vaddr >> 12) in RoaringBitmap
  3. Read Mm.active_cpus_mask \ {cpu0}:
     • Post ShootdownReq { mm_id, seq, range }
     • Assert IPI (LAPIC ICR / GIC SGI) ───────────────► [IRQ Handler: tlb_shootdown_ipi]
  4. Spin-wait (bounded) until                           • Flush local TLB for Mm:
     ack_mask == target_cpus_mask ◄─────────────────────── x86_64: invlpg / CR3 PCID reload
                                                           aarch64: dsb ishst; tlbi aside1is/vae1is
                                                         • Atomic fetch_or(1 << cpu_id) into ack_mask
  5. Safe point reached! Stale writable TLBs
     cannot exist on any core.
  6. Serialize Phase M.2 DirtyMapHeader +
     DirtySegmentDesc[] + RoaringContainer[]
     to migd EXT_OBINARY buffer.                        Next store re-marks PTE dirty cleanly!
```

---

## 2. `#p` Synthetic File Extensions (`port/src/devproc.rs`)

Zero syscalls are added. `#p` adds two synthetic files per process directory and four ASCII control verbs on `/proc/<pid>/ctl`:

| Synthetic File | Mode | `Qid` Subtype | Access Policy & Behavior |
|---|---|---|---|
| `/proc/<pid>/ctl` | `0o200` | `Qctl` | Accepts:<ul><li>`trackdirty start`: Initializes per-`Mm` dirty tracking epoch, arms PTE dirty tracking on mutable segments, and increments `mm_dirty_Session`.</li><li>`trackdirty stop`: Disarms tracking and restores normal writable PTE permissions on `aarch64`.</li><li>`trackdirty freeze`: Atomically sets `Mm.freeze_requested = true`, sends internal kernel quiesce rendezvous IPI/wakeup to all `RFMEM` sibling threads, waits until all siblings enter `ProcMigState::Frozen` at trap/syscall exit, and performs a final synchronous SMP TLB shootdown + dirty harvest.</li><li>`trackdirty thaw`: Clears `freeze_requested` and wakes all `Frozen` siblings cleanly (used on abort/rollback).</li></ul>Refuses with `Eperm` if `proc.noswap \|\| proc.private` (`factotum` protection!). |
| `/proc/<pid>/dirty` | `0o400` | `Qdirty` | **Requires `EXT_OBINARY` (`O_BINARY` open mode);** plain ASCII reads return `Einval` (`"dirty requires EXT_OBINARY"`). Reading from offset `0` snapshots a fresh `DirtySnapshotBlob` (`DirtyMapHeader` + `DirtySegmentDesc[S]` + `RoaringContainer[C]`), atomically clearing hardware PTE dirty bits and completing the synchronous SMP TLB shootdown *before* returning bytes. Subsequent reads at `offset > 0` slice from the connection's latched snapshot buffer until `close()` or `pread(..., offset=0)`. |
| `/proc/<pid>/snap` | `0o600` | `Qsnap` | **Requires `EXT_OBINARY` and `ProcMigState::Frozen` (`Ebusy` if running).**<ul><li>**Read (`Source Node`):** Emits `ProcSnapHeader` (`*b"R9PSNAP1"`) + architectural thread `Ureg`/FPU array (`x86_64` or `aarch64`) + `SnapFdRecord[fd_count]` (`StatefulHandle`, 36B `StatelessCapV2`, or `LocalSynthetic`) + canonical `/proc/<pid>/ns` mount table blob.</li><li>**Write (`Target Node`):** Reconstructs thread `Ureg`/FPU registers, `RFNOLEGACY` / `RFCKEY` security flags, `Mm` virtual segment table (backed by `ds/src/aead_pager.rs` slots), `Fgrp`, and namespace mounts into a freshly spawned target container process awaiting `trackdirty thaw`.</li></ul> |

### 2.1 Security & Containment Invariants in `#p`
1. **`factotum` Non-Migratability (`Eperm`):** Any process that has executed `echo noswap > /proc/self/ctl` or `echo private > /proc/self/ctl` (mandatory for `factotum`) has `PROC_SEC_NOSWAP | PROC_SEC_PRIVATE` asserted. Both `ctl` (`trackdirty *`) and `open("/proc/<pid>/dirty")` fail immediately with `Eperm` before touching page tables.
2. **Caller Authorization:** Opening `/proc/<pid>/dirty` or `/proc/<pid>/snap` requires either matching `principal_uid` (`caller.uid == target.uid`) or a domain migration capability (`MeshCert` `secops` / `migd` daemon UID verified via `EXT_CAP_TOKEN`).
3. **`RFNOLEGACY` Monotonicity:** When `ProcSnapHeader.proc_sec_flags & PROC_SEC_RFNOLEGACY != 0` is written to `/proc/<new_pid>/snap` on the target node, `RFNOLEGACY` is latched irreversibly on the target `Proc` *before* replaying any `ns` mounts or `SnapFdRecord` descriptors—guaranteeing a tampered snapshot cannot attach a `CHAN_UNTRUSTED_WIRE` legacy channel to an `RFNOLEGACY` process.

---

## 3. Portable Kernel Design (`port/src/proc_mig.rs` — `#![forbid(unsafe_code)]`)

To keep `port/src/devproc.rs` modular and strictly `#![forbid(unsafe_code)]`, all portable dirty-bitmap assembly, `RoaringBitmap` container encoding, `RFMEM` thread-group freeze rendezvous, and `ArchMmuDirtyOps` orchestration live in **`port/src/proc_mig.rs`**.

### 3.1 Safe Architecture Trait Contract (`ArchMmuDirtyOps`)

`port/` never touches raw page-table pointers (`CR3`, `TTBR0_EL1`), `Ureg` raw addresses, or APIC/GIC registers directly. Instead, `x86_64` and `aarch64` implement a single safe trait (while `riscv64` provides a 15-line `Err(Error::Enodev)` stub during the architecture parity freeze):

```rust
// port/src/proc_mig.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::error::{Error, Result};
use crate::migration_wire::{
    DirtyDomain, DirtyMapHeader, DirtySegmentDesc, MigArch, ProcSnapHeader,
    RoaringContainerHdr, RoaringContainerKind, SnapFdRecord,
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG,
    PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, SEG_FLAG_SHARED, SEG_FLAG_VENTI_BACKED,
};
use crate::wire_tlv_v2::VolatilityClass;

/// Opaque per-address-space identifier (`MmId`) avoiding raw pointer exposure in `port/`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MmId(pub u64);

/// Range of virtual pages (`vpage = vaddr >> 12`) within a single mutable segment.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VpageRange {
    pub base_vpage: u64,
    pub page_count: u64,
}

/// Callback sink receiving dirty 4 KiB virtual page indices (`vaddr >> 12`) during a PTE walk.
pub trait DirtyPageSink {
    fn record_dirty_vpage(&mut self, vpage_idx: u64);
}

/// Safe hardware abstraction implemented symmetrically in `x86_64/src/mmu.rs` and `aarch64/src/mmu.rs`.
/// (`riscv64/src/mmu.rs` returns `Err(Error::Enodev)` per ADR-008 Rev 2 parity freeze.)
pub trait ArchMmuDirtyOps {
    /// Returns `MigArch::X86_64` or `MigArch::Aarch64` (or `Err(Error::Enodev)` on frozen ports).
    fn mig_arch(&self) -> Result<MigArch>;

    /// Arms dirty-page tracking across `ranges` for address space `mm` and performs an initial
    /// synchronous SMP TLB shootdown across `active_cpus_mask`.
    fn arm_dirty_tracking(
        &self,
        mm: MmId,
        ranges: &[VpageRange],
        active_cpus_mask: u64,
    ) -> Result<()>;

    /// Atomically tests and clears hardware dirty state for every mapped 4 KiB page (and splits
    /// any mutable 2 MiB hugepages into 512 x 4 KiB PTEs on first pre-copy pass) across `ranges`,
    /// pushing dirty `vpage_idx` values into `sink`.
    ///
    /// MUST NOT return until a synchronous SMP TLB shootdown IPI completes and every CPU in
    /// `active_cpus_mask` has acknowledged flushing stale writable TLB entries for `mm`!
    fn harvest_and_clear_dirty(
        &self,
        mm: MmId,
        ranges: &[VpageRange],
        active_cpus_mask: u64,
        sink: &mut dyn DirtyPageSink,
    ) -> Result<u64>;

    /// Disarms dirty tracking (restores normal RW PTE state on `aarch64`) when migration aborts.
    fn disarm_dirty_tracking(
        &self,
        mm: MmId,
        ranges: &[VpageRange],
        active_cpus_mask: u64,
    ) -> Result<()>;

    /// Serializes architectural general-purpose + FPU/SIMD/TLS registers (`Ureg` + `FPState`)
    /// for a `Frozen` thread into an 8-byte-aligned byte buffer.
    fn save_frozen_thread_regs(&self, thread_slot: usize, out: &mut Vec<u8>) -> Result<()>;

    /// Restores architectural registers into a target `Frozen` thread prior to `thaw`.
    fn restore_frozen_thread_regs(&self, thread_slot: usize, src: &[u8]) -> Result<usize>;
}
```

### 3.2 `RFMEM` Thread-Group Freeze Barrier (`MmMigTracker`)

Every shared address space (`Mm`) embeds a lightweight, zero-`unsafe` `MmMigTracker`:

```rust
// port/src/proc_mig.rs (continued)

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigTrackState {
    Idle      = 0,
    PreCopy   = 1,
    Freezing  = 2,
    Frozen    = 3,
}

pub struct MmMigTracker {
    /// Bitmask of physical CPU IDs (`0..64`) currently running with this `Mm` loaded.
    pub active_cpus_mask: AtomicU64,
    /// Monotonic dirty harvest generation (`DirtyMapHeader.generation`).
    pub dirty_generation: AtomicU32,
    /// Monotonic segment-layout epoch (`segattach` / `segdetach` / `segbrk` increments this).
    pub mm_epoch: AtomicU64,
    /// Asserted by `trackdirty freeze`; checked on syscall/trap exit path of every sibling thread.
    pub freeze_requested: AtomicBool,
    /// Total threads sharing this `Mm` via `rfork(RFMEM)`.
    pub member_threads: AtomicU32,
    /// Count of threads currently parked inside `check_freeze_park_point()`.
    pub frozen_threads: AtomicU32,
}

impl MmMigTracker {
    pub const fn new() -> Self {
        Self {
            active_cpus_mask: AtomicU64::new(0),
            dirty_generation: AtomicU32::new(0),
            mm_epoch: AtomicU64::new(1),
            freeze_requested: AtomicBool::new(false),
            member_threads: AtomicU32::new(1),
            frozen_threads: AtomicU32::new(0),
        }
    }

    #[inline]
    pub fn on_switch_in(&self, cpu_id: usize) {
        if cpu_id < 64 {
            self.active_cpus_mask.fetch_or(1u64 << cpu_id, Ordering::SeqCst);
        }
    }

    #[inline]
    pub fn on_switch_out(&self, cpu_id: usize) {
        if cpu_id < 64 {
            self.active_cpus_mask.fetch_and(!(1u64 << cpu_id), Ordering::SeqCst);
        }
    }

    #[inline]
    pub fn bump_mm_epoch(&self) {
        self.mm_epoch.fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    pub fn all_siblings_frozen(&self) -> bool {
        self.freeze_requested.load(Ordering::Acquire)
            && self.frozen_threads.load(Ordering::Acquire)
                >= self.member_threads.load(Ordering::Acquire)
    }
}
```

* **Deadlock-Free Kernel Boundary Parking:** Threads **never** freeze in the middle of holding a kernel `SpinLock`, `QLock`, or `FidShard` lock. Instead, `check_freeze_park_point()` executes at the exact same kernel-exit boundary where Plan 9 checks pending process notes (`up->nnote`):
  1. When `migd` writes `trackdirty freeze` to `/proc/<pid>/ctl`, the kernel sets `mm.mig.freeze_requested = true`, wakes any interruptible `Rendezvous` sleepers in the `RFMEM` group with an internal `WakeReason::MigFreeze` (which restarts the blocking syscall cleanly on `thaw` or target resume!), and sends a reschedule IPI to any core running a sibling thread in user mode.
  2. Each sibling enters `check_freeze_park_point()` right before `iretq` / `eret`, increments `frozen_threads`, wakes the `ctl` waiter once `frozen_threads == member_threads`, and sleeps on `mm.freeze_rendezvous` until `freeze_requested` clears (`thaw`) or the source process is reaped after Step 5 `COMMIT ACK`.

### 3.3 Safe `RoaringContainer` Dirty Stream Serializer

```rust
// port/src/proc_mig.rs (continued)

/// Accumulates sorted dirty 4 KiB page indices (`vaddr >> 12`) per 256 MiB chunk (`high_key = vpage >> 16`)
/// and serializes Phase M.2 `DirtyMapHeader` + `DirtySegmentDesc[]` + `RoaringContainer[]`.
pub struct RoaringDirtyAccumulator {
    // Sorted `(high_key, Vec<u16>)` buckets; converts > 4096 entries to 8192B Bitmap automatically.
    chunks: Vec<(u32, Vec<u16>)>,
    total_dirty: u64,
}

impl RoaringDirtyAccumulator {
    pub const fn new() -> Self {
        Self {
            chunks: Vec::new(),
            total_dirty: 0,
        }
    }

    pub fn total_dirty(&self) -> u64 {
        self.total_dirty
    }

    /// Encodes all containers into 8-byte-aligned `RoaringContainerHdr` + payload records.
    pub fn encode_containers(&self, out: &mut Vec<u8>) -> Result<u16> {
        if self.chunks.len() > u16::MAX as usize {
            return Err(Error::E2big);
        }
        for (high_key, lows) in &self.chunks {
            if lows.is_empty() {
                continue;
            }
            let card_minus_one = (lows.len() - 1) as u16;
            if lows.len() <= 4096 {
                // Array Container: 2 bytes per u16 entry, padded to 8-byte boundary
                let payload_len = (lows.len() * 2) as u32;
                let hdr = RoaringContainerHdr {
                    high_key: *high_key,
                    kind: RoaringContainerKind::Array,
                    cardinality_minus_one: card_minus_one,
                    payload_byte_len: payload_len,
                };
                let mut hdr_bytes = [0u8; RoaringContainerHdr::LEN];
                hdr.encode(&mut hdr_bytes).map_err(|_| Error::Einval)?;
                out.extend_from_slice(&hdr_bytes);

                for &low in lows {
                    out.extend_from_slice(&low.to_le_bytes());
                }
                while (out.len() & 0x7) != 0 {
                    out.push(0);
                }
            } else {
                // Bitmap Container: fixed 8192 bytes (65,536 bits, naturally 8-byte aligned)
                let hdr = RoaringContainerHdr {
                    high_key: *high_key,
                    kind: RoaringContainerKind::Bitmap,
                    cardinality_minus_one: card_minus_one,
                    payload_byte_len: 8192,
                };
                let mut hdr_bytes = [0u8; RoaringContainerHdr::LEN];
                hdr.encode(&mut hdr_bytes).map_err(|_| Error::Einval)?;
                out.extend_from_slice(&hdr_bytes);

                let start = out.len();
                out.resize(start + 8192, 0);
                let bmap = &mut out[start..start + 8192];
                for &low in lows {
                    let byte_idx = (low as usize) >> 3;
                    let bit_idx = (low as usize) & 7;
                    bmap[byte_idx] |= 1u8 << bit_idx;
                }
            }
        }
        Ok(self.chunks.len() as u16)
    }
}

impl DirtyPageSink for RoaringDirtyAccumulator {
    fn record_dirty_vpage(&mut self, vpage_idx: u64) {
        let high_key = (vpage_idx >> 16) as u32;
        let low = (vpage_idx & 0xFFFF) as u16;

        match self.chunks.last_mut() {
            Some((last_hk, vec)) if *last_hk == high_key => {
                if vec.last().copied() != Some(low) {
                    vec.push(low);
                    self.total_dirty += 1;
                }
            }
            _ => {
                if let Ok(pos) = self.chunks.binary_search_by_key(&high_key, |&(hk, _)| hk) {
                    let vec = &mut self.chunks[pos].1;
                    if let Err(ins) = vec.binary_search(&low) {
                        vec.insert(ins, low);
                        self.total_dirty += 1;
                    }
                } else {
                    let mut v = Vec::with_capacity(64);
                    v.push(low);
                    self.chunks.push((high_key, v));
                    self.chunks.sort_unstable_by_key(|&(hk, _)| hk);
                    self.total_dirty += 1;
                }
            }
        }
    }
}

/// Builds a complete `EXT_OBINARY` `/proc/<pid>/dirty` snapshot buffer.
pub fn build_proc_dirty_snapshot<A: ArchMmuDirtyOps>(
    arch: &A,
    mm_id: MmId,
    tracker: &MmMigTracker,
    is_frozen: bool,
    proc_sec_flags: u32,
    segments: &[DirtySegmentDesc],
) -> Result<Vec<u8>> {
    if (proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
        return Err(Error::Eperm);
    }
    let mig_arch = arch.mig_arch()?;

    // Collect only mutable, non-Venti-backed ranges for hardware PTE dirty harvesting.
    // QTIMMUTABLE Venti-backed segments (e.g. SG_TEXT, rodata) carry `SEG_FLAG_VENTI_BACKED`
    // and their 32B BLAKE3 score in `DirtySegmentDesc`, transferring ZERO pages over the wire!
    let mut mutable_ranges = Vec::new();
    let mut has_shared = false;
    for seg in segments {
        if (seg.seg_flags & SEG_FLAG_SHARED) != 0 {
            has_shared = true;
        }
        if (seg.seg_flags & SEG_FLAG_VENTI_BACKED) == 0
            && seg.volatility != VolatilityClass::Immutable
        {
            mutable_ranges.push(VpageRange {
                base_vpage: seg.base_page,
                page_count: seg.page_count,
            });
        }
    }

    let mut acc = RoaringDirtyAccumulator::new();
    let active_mask = tracker.active_cpus_mask.load(Ordering::SeqCst);
    arch.harvest_and_clear_dirty(mm_id, &mutable_ranges, active_mask, &mut acc)?;

    let mut roaring_bytes = Vec::new();
    let container_count = acc.encode_containers(&mut roaring_bytes)?;
    let generation = tracker.dirty_generation.fetch_add(1, Ordering::AcqRel) + 1;

    let mut flags = DIRTY_FLAG_CLEARED_ON_READ;
    if is_frozen {
        flags |= DIRTY_FLAG_FROZEN_FINAL;
    }
    if has_shared {
        flags |= DIRTY_FLAG_HAS_SHARED_SEG;
    }

    let hdr = DirtyMapHeader {
        arch: mig_arch,
        domain: DirtyDomain::ProcessMm,
        flags,
        generation,
        dirty_page_count: acc.total_dirty(),
        roaring_byte_len: roaring_bytes.len() as u32,
        proc_sec_flags,
        mm_epoch: tracker.mm_epoch.load(Ordering::Acquire),
        segment_count: segments.len() as u16,
        container_count,
    };

    let total_len = DirtyMapHeader::LEN
        + (segments.len() * DirtySegmentDesc::LEN)
        + roaring_bytes.len();
    let mut blob = Vec::with_capacity(total_len);
    blob.resize(DirtyMapHeader::LEN + segments.len() * DirtySegmentDesc::LEN, 0);

    hdr.encode(&mut blob[0..DirtyMapHeader::LEN])
        .map_err(|_| Error::Einval)?;
    for (i, seg) in segments.iter().enumerate() {
        let off = DirtyMapHeader::LEN + i * DirtySegmentDesc::LEN;
        seg.encode(&mut blob[off..off + DirtySegmentDesc::LEN])
            .map_err(|_| Error::Einval)?;
    }
    blob.extend_from_slice(&roaring_bytes);
    Ok(blob)
}
```

---

## 4. Symmetric `x86_64` & `aarch64` MMU Dirty Harvest + SMP Shootdown

All architecture-specific page-table mutations and TLB shootdowns are confined to **`x86_64/src/mmu.rs`** and **`aarch64/src/mmu.rs`**, documented 1:1 in **`UNSAFE-AUDIT.md`**.

### 4.1 2 MiB Superpage Demotion on Mutable Segments (Preserving `QTIMMUTABLE` 2 MiB PMDs!)
* **Immutable Segments (`SEG_FLAG_VENTI_BACKED` / `VolatilityClass::Immutable`):** 2 MiB superpages (`SuperpageResidency`) are **never** split or walked—their 32-byte BLAKE3 Venti score is emitted in `DirtySegmentDesc`, and the destination node faults and promotes them directly into 2 MiB PMDs!
* **Mutable Segments (`DATA`, `BSS`, `STACK`, `SG_SHARED`):** On `arm_dirty_tracking`, if any mutable segment contains a 2 MiB hugepage mapping (`PS=1` on `x86_64` PDE; `Block` descriptor at L2 on `aarch64`), the MMU splits it in-place into a 4 KiB page table (`512` contiguous 4 KiB PTEs preserving physical frame permissions) *before* executing the synchronous shootdown so subsequent dirty passes track at fine 4 KiB granularity instead of amplifying writes by $512\times$.

### 4.2 `x86_64` Implementation (`x86_64/src/mmu.rs`)

* **PTE Bit Discipline:**
  * `PTE_PRESENT = 1 << 0`
  * `PTE_WRITABLE = 1 << 1`
  * `PTE_DIRTY = 1 << 6`
* **Atomic Test-and-Clear (`lock and`):**
  Because the x86-64 hardware page walker sets `PTE_DIRTY` atomically using locked read-modify-write bus cycles, clearing bit 6 MUST also use an atomic RMW (`AtomicU64::fetch_and(!PTE_DIRTY, Ordering::AcqRel)`), never a non-atomic load+store (which could clobber a concurrent `PTE_ACCESSED` or `PTE_DIRTY` update from another core prior to the IPI!).
* **Synchronous Per-`Mm` Shootdown IPI (`VECTOR_TLB_SHOOTDOWN`):**
  1. Initiator core flushes its own TLB entries (`invlpg` per cleared dirty page if `cleared_count <= 32`, else full non-global PCID/CR3 flush).
  2. Computes `remote_targets = active_cpus_mask & !(1u64 << this_cpu)`.
  3. If `remote_targets != 0`: publishes `TlbShootdownMailbox { cr3_phys, start_va, page_count, ack_mask: 0, generation }` under `SHOOTDOWN_LOCK`, dispatches LAPIC/x2APIC fixed IPI `VECTOR_TLB_SHOOTDOWN` to `remote_targets`, and spin-waits with `core::hint::spin_loop()` until `ack_mask.load(Ordering::Acquire) == remote_targets`.

```rust
// x86_64/src/mmu.rs (excerpt — every unsafe block paired with UNSAFE-AUDIT.md)

const PTE_PRESENT: u64  = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_DIRTY: u64    = 1 << 6;

/// Atomically clears hardware `PTE_DIRTY` on a 4 KiB leaf PTE and returns `true` if it was dirty.
#[inline]
fn x86_test_and_clear_pte_dirty(pte_atomic: &core::sync::atomic::AtomicU64) -> bool {
    use core::sync::atomic::Ordering;
    let prev = pte_atomic.fetch_and(!PTE_DIRTY, Ordering::AcqRel);
    (prev & (PTE_PRESENT | PTE_DIRTY)) == (PTE_PRESENT | PTE_DIRTY)
}

#[inline]
unsafe fn x86_flush_tlb_range_local(cr3_target: u64, base_va: usize, pages: usize) {
    // SAFETY: `invlpg` and `mov cr3` are privileged Ring-0 TLB invalidation instructions that
    // flush cached translations without altering architectural memory contents. Audited in UNSAFE-AUDIT.md.
    let current_cr3: u64;
    core::arch::asm!("mov {}, cr3", out(reg) current_cr3, options(nomem, nostack, preserves_flags));
    if (current_cr3 & !0xFFF) != (cr3_target & !0xFFF) {
        return;
    }
    if pages <= 32 {
        for i in 0..pages {
            let va = base_va + (i << 12);
            core::arch::asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags));
        }
    } else {
        core::arch::asm!("mov cr3, {}", in(reg) current_cr3, options(nostack, preserves_flags));
    }
}
```

### 4.3 `aarch64` Implementation (`aarch64/src/mmu.rs`)

* **PTE Bit Discipline (ARMv8.0-A + ARMv8.1-A Universal Compatibility):**
  * `PTE_VALID_PAGE = 0b11` (L3 4 KiB page descriptor)
  * `PTE_AP_RO_BIT = 1 << 7` (`AP[2]`: `0` = Read/Write, `1` = Read-Only)
  * `PTE_DBM_HW = 1 << 51` (Hardware Dirty Bit Modifier when `FEAT_HAFDBS` is active)
  * `PTE_SW_WRITE_CAP = 1 << 55` (Software OS-reserved bit: segment is logically writable!)
  * `PTE_SW_DIRTY = 1 << 56` (Software OS-reserved bit: page was written since last harvest!)
* **Atomic Harvest & Broadcast Inner-Shareable `TLBI` + Synchronous IPI Completion:**
  1. For each L3 PTE with `PTE_VALID_PAGE` and `PTE_SW_WRITE_CAP`:
     * Atomically `fetch_update` (`AcqRel`): if `(pte & PTE_SW_DIRTY) != 0` or `(pte & PTE_AP_RO_BIT) == 0`, set `PTE_AP_RO_BIT` (Read-Only) and clear `PTE_SW_DIRTY`.
     * Record `vpage_idx` in `DirtyPageSink` if `PTE_SW_DIRTY` was set (or on the initial pass if `(pte & PTE_AP_RO_BIT) == 0`).
  2. **Why `TLBI VAE1IS` Alone Is Almost Enough—And Why We Still Pair `DSB ISH` + Remote Context Sync:**
     On `aarch64`, `dsb ishst` $\to$ `tlbi vae1is` / `tlbi aside1is` $\to$ `dsb ish` broadcasts TLB invalidation in hardware across the Inner Shareable domain! However, a remote CPU currently executing in EL0 could have an instruction pipeline in flight that has not executed a context-synchronization event (`ISB`), or could be mid-`DataAbort` CAS on `aarch64_try_fast_dirty_fault`. Issuing a lightweight GICv2/GICv3 SGI (`SGI_TLB_SYNC`) to `remote_targets` ensures remote cores execute an exception entry/return (`ERET` = architectural context synchronization) and drains any concurrent fast-fault handler before `harvest_and_clear_dirty` returns!
* **$O(1)$ Lock-Free Fast Write-Fault Handler (`aarch64/src/trap.rs` $\to$ `mmu.rs`):**
  When a user or kernel store hits a page with `AP[2] == 1` (`ESR_EL1` Permission Fault Level 3, `WnR == 1`):
  ```rust
  // aarch64/src/mmu.rs (called at top of Data Abort before taking Mm QLock!)
  #[inline]
  pub fn aarch64_try_fast_dirty_fault(ttbr0_l0: &PageTable, fault_va: usize, asid: u16) -> bool {
      let Some(pte_atomic) = ttbr0_l0.lookup_l3_atomic(fault_va) else {
          return false;
      };
      let mut cur = pte_atomic.load(core::sync::atomic::Ordering::Acquire);
      loop {
          if (cur & 0b11) != 0b11 || (cur & PTE_SW_WRITE_CAP) == 0 {
              return false; // Genuine permission fault or demand-paged slot!
          }
          if (cur & PTE_AP_RO_BIT) == 0 && (cur & PTE_SW_DIRTY) != 0 {
              return true; // Sibling CPU already marked it dirty & RW!
          }
          let next = (cur & !PTE_AP_RO_BIT) | PTE_SW_DIRTY;
          match pte_atomic.compare_exchange_weak(
              cur,
              next,
              core::sync::atomic::Ordering::AcqRel,
              core::sync::atomic::Ordering::Acquire,
          ) {
              Ok(_) => {
                  // Flush stale RO TLB entry for `(asid, fault_va >> 12)`
                  let tlbi_operand = ((asid as u64) << 48) | (((fault_va >> 12) as u64) & 0x0000_FFFF_FFFF_FFFF);
                  // SAFETY: Invalidates single VA+ASID L3 translation in Inner Shareable domain
                  // after relaxing RO -> RW permission. Audited in UNSAFE-AUDIT.md.
                  unsafe {
                      core::arch::asm!(
                          "dsb ishst",
                          "tlbi vae1is, {op}",
                          "dsb ish",
                          "isb",
                          op = in(reg) tlbi_operand,
                          options(nostack, preserves_flags),
                      );
                  }
                  return true;
              }
              Err(actual) => cur = actual,
          }
      }
  }
  ```

---

## 5. `UNSAFE-AUDIT.md` Lockstep Entries

Every `unsafe` block introduced in Phase M.3 resides strictly inside `x86_64/src/mmu.rs` and `aarch64/src/mmu.rs` (`port/` has **zero** `unsafe` blocks). The following four rows MUST be added in lockstep to `UNSAFE-AUDIT.md`:

| File & Function | Target Arch | Invariant & Safety Justification |
|---|---|---|
| `x86_64/src/mmu.rs::x86_flush_tlb_range_local` | `x86_64` | Executes Ring-0 `invlpg` or `mov cr3` reload only after comparing active `CR3` physical root against target `Mm` root; touches zero memory allocations. |
| `x86_64/src/mmu.rs::x86_send_tlb_shootdown_ipi` | `x86_64` | Writes validated CPU APIC IDs to local APIC/x2APIC ICR for fixed vector `VECTOR_TLB_SHOOTDOWN` while holding `SHOOTDOWN_LOCK` with `TlbShootdownMailbox` published via `Release` ordering. |
| `aarch64/src/mmu.rs::aarch64_tlbi_range_inner_shareable` | `aarch64` | Executes `dsb ishst`, `tlbi vae1is` / `tlbi aside1is`, `dsb ish`, `isb` for a valid 16-bit ASID and 4 KiB page-aligned virtual address operand. |
| `aarch64/src/mmu.rs::aarch64_try_fast_dirty_fault` | `aarch64` | Performs `tlbi vae1is` after atomic `compare_exchange_weak` transitions L3 PTE from `(AP_RO \| SW_WRITE_CAP)` to `(AP_RW \| SW_WRITE_CAP \| SW_DIRTY)` on an already-pinned physical frame. |

---

## 6. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.3a (`RED` — Portable Unit & Mock-MMU Tests First):**
   * Implement `MockArchMmu` in `port/src/proc_mig.rs` tests simulating a 4-CPU `active_cpus_mask`, 256 MiB boundary crossing (`high_key = 0` and `high_key = 1`), `> 4096` dirty pages (triggering `Array` $\to$ `Bitmap` Roaring container promotion), `SEG_FLAG_VENTI_BACKED` skip assertions, and `PROC_SEC_PRIVATE | PROC_SEC_NOSWAP` `Eperm` rejection.
   * Confirm `cargo xtask test` fails (`RED`) before filling in `build_proc_dirty_snapshot`.
2. **Step M.3b (Portable `#p` Wiring & Owner Diff Review Pause):**
   * Wire `Qdirty`, `Qsnap`, and `ctl` (`trackdirty start|stop|freeze|thaw`) into `port/src/devproc.rs` and `check_freeze_park_point()` into the portable syscall/trap return path.
   * **Pause for mandatory owner diff review on `port/src/proc_mig.rs` and `port/src/devproc.rs`!**
3. **Step M.3c (Symmetric `x86_64` & `aarch64` MMU + `UNSAFE-AUDIT.md`):**
   * Land `ArchMmuDirtyOps` in `x86_64/src/mmu.rs` and `aarch64/src/mmu.rs` (plus `Enodev` stub in `riscv64/src/mmu.rs`), update `UNSAFE-AUDIT.md` 1:1, and pass `cargo xtask check`.
4. **Step M.3d (2-CPU SMP QEMU Dirty-Tracking Torture Gate — `2x GREEN`):**
   * Add `xtask/src/test_proc_dirty.rs` (`cargo xtask test-proc-dirty --arch x86-64` and `--arch aarch64`) driven out-of-band via Phase M.1's `/dev/virtio-ports/cc` + `r9-cc`.

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M3-G1** | `cargo xtask check` | Zero `unsafe` in `port/src/proc_mig.rs` & `port/src/devproc.rs`; `UNSAFE-AUDIT.md` matches `{x86_64,aarch64}/src/mmu.rs` line-for-line; `clippy -D warnings` clean across all targets. | Host + cross-arch builds |
| **M3-G2** | `cargo xtask test` | 1. `proc_dirty_skips_venti_immutable_segments_zero_wire_pages`<br>2. `proc_dirty_promotes_roaring_array_to_bitmap_above_4096_pages`<br>3. `proc_dirty_refuses_private_and_noswap_factotum_with_eperm`<br>4. `proc_dirty_requires_ext_obinary_flag`<br>5. `proc_snap_requires_frozen_state_and_latches_rfnolegacy` | Host unit suite (`2x GREEN`) |
| **M3-G3** | `cargo xtask test-proc-dirty --arch x86-64`<br>`cargo xtask test-proc-dirty --arch aarch64` | Boots `-smp 2` QEMU VM (`q35` on `x86_64`, `virt` on `aarch64`) controlled via `r9-cc` and runs a native `libstd_r9` 2-thread (`rfork(RFPROC \| RFMEM \| RFSTACK)`) memory mutator (native static ELF64 `dirty-torture.elf`):<br>1. **Zero Missed SMP Dirty Pages:** Thread B on CPU 1 tight-loops mutating pseudo-random 4 KiB pages across a 32 MiB buffer while Thread A / controller on CPU 0 runs 10 consecutive pre-copy reads of `/proc/<pid>/dirty` followed by `trackdirty freeze` + final `/proc/<pid>/dirty` read.<br>2. **Shadow Mirror BLAKE3 Verification:** Applying only the harvested dirty 4 KiB pages from passes $1..=11$ onto an initially zeroed shadow buffer produces a **bit-identical 32-byte BLAKE3 digest** to the frozen target process's actual 32 MiB segment!<br>3. **Rollback Thaw Continuity:** Issuing `trackdirty thaw` resumes both `RFMEM` threads cleanly with zero lost register or TLS state.<br>4. **`factotum` Guard Pin:** Attempting `echo 'trackdirty start' > /proc/<factotum_pid>/ctl` returns `Eperm`. | Must pass `2x GREEN` on **both** `x86_64` (`q35 -smp 2`) and `aarch64` (`virt -smp 2`) |

---

## 7. Files Touched Summary

* `port/src/proc_mig.rs` *(New — `#![no_std]`, `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/devproc.rs` & `port/src/lib.rs` *(Add `Qdirty`, `Qsnap`, `trackdirty` verbs, freeze park hook — **owner diff review required**)*
* `x86_64/src/mmu.rs` & `x86_64/src/trap.rs` *(Implement `ArchMmuDirtyOps` + `VECTOR_TLB_SHOOTDOWN` synchronous IPI)*
* `aarch64/src/mmu.rs` & `aarch64/src/trap.rs` *(Implement `ArchMmuDirtyOps` + `aarch64_try_fast_dirty_fault` + `SGI_TLB_SYNC`)*
* `riscv64/src/mmu.rs` *(15-line `Err(Error::Enodev)` trait stub per parity freeze)*
* `UNSAFE-AUDIT.md` *(Add 4 audited MMU/TLB rows in 1:1 lockstep)*
* `sys/src/cmd/dirty-torture/` & `xtask/src/test_proc_dirty.rs` *(2-CPU `RFMEM` BLAKE3 shadow-mirror QEMU gate)*
* `flake.nix` *(Add `.#gate-proc-dirty-x64` and `.#gate-proc-dirty-arm64`)*