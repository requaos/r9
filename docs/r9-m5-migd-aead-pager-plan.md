# Phase M.5: Userspace `migd` / `migctl`, Zero-Copy `BulkPage` Target Staging (`ds/src/aead_pager.rs`) & `MeshBeaconV1` Proactive Evacuation

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.5 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:**
  * **Phase M.1:** `port/src/devvirtioport.rs` + `sys/src/cmd/r9-cc/` (out-of-band 2-VM & 12-VM QEMU/minimega control)
  * **Phase M.2:** `port/src/migration_wire.rs` (`DirtyMapHeader`, `DirtySegmentDesc`, `RoaringContainerHdr`, `ProcSnapHeader`, `SnapFdRecord`, `TreclaimBatchHdr`)
  * **Phase M.3:** `port/src/proc_mig.rs` + `port/src/devproc.rs` (`/proc/<pid>/{ctl,dirty,snap}` + symmetric `x86_64`/`aarch64` SMP TLB shootdown)
  * **Phase M.4:** `port/src/reclaim_batch.rs` + `port/src/lease.rs` (revoke-free `Treclaim(LIVE_SWAP)` & `ClientSet::swap_client`)
  * Existing `ds/src/aead_pager.rs`, `port/src/pager_bridge.rs`, `{x86_64,aarch64}/src/aead_fault.rs`, `sys/src/cmd/factotum/`, `cmd/beacon`, and `cmd/discover`
* **Unlocks:**
  * End-to-end live migration of native `libstd_r9` single- and multi-threaded (`rfork(RFMEM | RFSTACK)`) user processes across `NodeId_A` $\to$ `NodeId_B` with `< 15 ms` freeze cutover
  * **Phase M.6 (`#G`)** & **Phase M.7 (`#V`)** attachment onto `migd`'s 5-phase pre-copy and cutover state machine
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, native static ELF64 via `rust-lld`, `#![forbid(unsafe_code)]` in `ds/`, `port/`, `sys/src/cmd/migd/`, and `sys/src/cmd/migctl/`, symmetric `x86_64` + `aarch64` parity, 1:1 `UNSAFE-AUDIT.md` lockstep, **owner diff review required on `port/src/pager_bridge.rs` & `port/src/devproc.rs` target staging hooks**)

---

## 1. Architectural Overview & Core Performance Win

Phases M.2, M.3, and M.4 built the wire codecs, local `#p` SMP dirty-page harvester, and remote `fossil01` revoke-free `Treclaim(LIVE_SWAP)` engine. **Phase M.5** connects them across two compute nodes (`NodeId_A` $\to$ `NodeId_B`) using a pure-Rust `9P2000.aead` synthetic file server (**`sys/src/cmd/migd/`**), an operator/autonomic CLI (**`sys/src/cmd/migctl/`**), and a zero-copy target staging bridge into **`ds/src/aead_pager.rs`**.

### Three Architectural Breakthroughs in Phase M.5

1. **Zero-Copy Sealed `BulkPage` Staging $\to$ Instant Target Resume (Lazy `#PF` Decryption):**
   * On traditional hypervisors and OS migrators, the target node must decrypt, copy, and touch every gigabyte of incoming RAM *before* or *during* the stop-and-copy cutover window, thrashing L1/L2/L3 caches and inflating freeze latency.
   * On Plan r9, target `migd` exports a synthetic migration session tree (`/mnt/mig/sessions/<sid>/mem`) over **`9P2000.aead`**. Source `migd` streams dirty 4 KiB pages via `Tstream` (`132`) on **`MeshLane::BulkPage`** with `FrameFlags::PAGE_ALIGNED | FrameFlags::HAS_PAYLOAD`.
   * Target kernel ingress (`port/src/devmnt.rs` / `exportfs.rs` $\to$ `port/src/pager_bridge.rs`) verifies the 16-byte Header MAC (`"r9 hdr mac"`) *before* allocating physical frames, places the sealed 4 KiB ChaCha20 ciphertext frames directly into `UninitializedFrame` slots inside **`ds/src/aead_pager.rs`** (`SealedPageTicket`), and verifies the 32-byte Payload MAC (`"r9 pkt mac"`).
   * **Overwrite Coalescing Across Pre-Copy Rounds:** When pre-copy Round $k+1$ re-dirties virtual page `vpage`, `aead_pager.rs` atomically replaces the old `SealedPageTicket` in `BackingStore` (scrubbing and freeing the superseded ciphertext frame immediately) without ever having wasted CPU cycles decrypting Round $k$'s overwritten version!
   * **Sub-15ms Cutover:** At Step 5 `COMMIT`, target threads resume *immediately* with unmapped PTEs pointing to `aead_pager` tickets. Pages decrypt lazily on first `#PF` at ChaCha20 block counter `1 + 64 * page_idx` using `{x86_64,aarch64}/src/aead_fault.rs` (writing the faulting 64B cache line hot into L1, streaming the remaining 4,032B via non-temporal `MOVNTDQ`/`STNP`, and scrubbing `ymm`/`NEON` registers before `iretq`/`eret`).
2. **In-Band `Trekey(MARKER)` Safety on Staged Target Frames:**
   * If a multi-gigabyte pre-copy crosses `REKEY_AFTER_PACKETS` (or a test-forced re-key threshold), `pager_bridge::materialize_retiring_generation(gen_g)` drains and decrypts any staged `SealedPageTicket` slots bound to retiring RX key generation $g$ *before* generation $g$'s `LaneKeys` are zeroized, preserving RFC 9200 §6.3.5 forward secrecy with zero page loss!
3. **`MeshBeaconV1` Discovery & 30s/330s Staged Health Evacuation:**
   * Compute nodes run `migd --serve` and announce availability via `cmd/beacon`:
     ```rc
     beacon -r cpu:mig -p 564 -t "arch=x86_64,ram_free_mb=1536,venus=1,vm=1" -g 0x0008 &
     ```
   * `cmd/discover` authenticates peers via `factotum` (`Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3`), enforces `revoked.roar` CRL checks in $O(1)$ time, and posts `/srv/<node_hex>_cpu_mig` + `/n/dom/<dom>/services/cpu/mig/<node_hex>`.
   * When an operator runs `migctl drain` (or local link telemetry detects graceful node drain / peer degradation while secondary mesh relays remain reachable inside the 30s–330s window), `migctl` selects a `Healthy` target matching `arch=` and `req_group` bitmasks and evacuates eligible user processes automatically.

```text
====================================================================================================
                  PHASE M.5 ZERO-COPY `BulkPage` -> `ds/aead_pager.rs` DATAFLOW
====================================================================================================

  Source Node (NodeId_A: cpu01)                            Target Node (NodeId_B: cpu02)
  ─────────────────────────────                            ─────────────────────────────
  [user/migd (Outbound Orchestrator)]                      [Kernel 9P2000.aead Ingress + migd]
   1. Open /proc/<pid>/dirty (EXT_OBINARY)                  1. Stage 1: Verify 16B "r9 hdr mac"
   2. Open /proc/<pid>/mem                                     BEFORE allocating physical frames!
   3. Mount /srv/<NodeId_B>_cpu_mig -> /n/mig_dst           2. Stage 2: Place sealed 4KB pages into
   4. Write /n/mig_dst/clone -> session <sid>                  UninitializedFrame + verify 32B MAC.
   5. Pre-Copy Loop (Rounds 1..=8):                         3. Bind SealedPageTicket(gen, nonce,
      • Read DirtyMapHeader + RoaringBitmap                    1 + 64*i) in ds/src/aead_pager.rs
      • Skip SEG_FLAG_VENTI_BACKED (32B CAS score!)            for target /proc/<new_pid> Mm!
      • Batch contiguous dirty 4KB pages (up to 64 pgs)        (Re-dirtied page? Scrub & replace
      • Tstream on MeshLane::BulkPage (PAGE_ALIGNED=1) ──────►  ticket in O(1) without decrypting!)
   6. Stop-and-Copy (< 15 ms):                              4. Write /proc/<new_pid>/snap:
      • echo "trackdirty freeze" > /proc/<pid>/ctl             • Latch RFNOLEGACY / RFCKEY first!
      • Final /proc/<pid>/dirty delta -> BulkPage ───────────► • Bind Venti CAS segments (0 wire B)
      • Read /proc/<pid>/snap -> Metadata Lane ──────────────► • Install StatelessCapV2 FDs (0 RPCs)
      • Mint Keyed BLAKE3 `handoff_proof` ───────────────────► • Execute Treclaim(LIVE_SWAP) on
                                                                 fossil01 Control Lane (1 RTT, 0 rev)
   7. Receive `committed <new_pid>` on Control ◄────────────── • echo "trackdirty thaw" > ctl
      • Reap frozen source /proc/<pid>                         • Resumed threads fault & decrypt
      (Any error before step 7 -> `trackdirty thaw`!)            lazily via aead_fault.rs!
```

---

## 2. Target Synthetic Migration Tree (`/n/mig_dst`, Exported by `migd --serve`)

Following the exact `clone`-multiplexed Plan 9 synthetic file server idiom used by `/net/tcp`, `#G` (`/dev/gpu`), and `#V` (`/dev/vm`), `migd --serve` posts its 9P service descriptor to `/srv/mig` and exports it on port `564` over `9P2000.aead`:

| Exported Path | Mode | `9P2000.aead` Lane | Semantics |
|---|---|---|---|
| `/clone` | `0o660` | `Control` (`0`) | Opening `/clone` verifies caller's `EXT_CAP_TOKEN` + `MeshCert` (`req_group` bitmask and `revoked.roar` CRL), spawns an isolated target container process in `ProcMigState::Frozen` (`rfork(RFPROC \| RFNAMEG \| RFFDG \| RFMEM)` parked before `exec`), allocates session `<sid>`, and redirects the open channel to `/<sid>/ctl`. |
| `/<sid>/ctl` | `0o660` | `Control` (`0`) | Transactional session state machine commands:<ul><li>`begin arch=<x86_64\|aarch64> pid=<u32> sec_flags=<hex> mm_epoch=<u64>`</li><li>`seg <idx> base=<u64> pages=<u64> flags=<hex> vol=<hex> score=<hex64\|none>`</li><li>`reclaim server=<node_hex> nonce=<u64> proof=<hex64> entries=<hex>`</li><li>`commit` $\to$ runs final validation, `Treclaim(LIVE_SWAP)`, `thaw`, and replies `committed <target_pid>`</li><li>`abort <reason>` $\to$ scrubs all staged `aead_pager` frames and reaps container process</li></ul> |
| `/<sid>/status` | `0o440` | `Control` (`0`) | ASCII telemetry: `state=<Staging\|Cutover\|Committed\|Aborted> rounds=<u32> staged_pages=<u64> overwritten_pages=<u64> target_pid=<u32>\n`. |
| `/<sid>/pages` | `0o220` | `BulkPage` (`2`) | Accepts `Tstream` / `Twrite` with `FrameFlags::PAGE_ALIGNED \| FrameFlags::HAS_PAYLOAD`. `StreamParamBlock.offset_le` carries `vpage_idx << 12` (`vaddr` of first page in contiguous batch, up to `64` pages = `256 KiB` per packet). Kernel `pager_bridge` intercepts `PAGE_ALIGNED` writes targeting `/<sid>/pages` (or `/proc/<target_pid>/aead_stage`) to deposit sealed `UninitializedFrame`s directly into `ds/src/aead_pager.rs` with zero userland bounce copies! |
| `/<sid>/snap` | `0o220` | `Metadata` (`1`) | Receives the `EXT_OBINARY` `ProcSnapHeader` + thread `Ureg`/FPU registers + `SnapFdRecord[]` + `/proc/<pid>/ns` mount script during Phase 3 (Stop-and-Copy). |

---

## 3. Zero-Copy Target Staging in `ds/src/aead_pager.rs` & `port/src/pager_bridge.rs`

### 3.1 Overwrite-Safe `AeadStageTable` (`ds/src/aead_pager.rs` — `#![forbid(unsafe_code)]`)

During iterative pre-copy (Rounds $1 \dots R$), hot stack and heap pages may be transmitted 2–4 times before the freeze barrier. `ds/src/aead_pager.rs` manages `SealedPageTicket` slots per virtual page index (`vpage = vaddr >> 12`) with three strict guarantees:

1. **Zero-Decrypt Overwrite Replacement:** Installing a newer round's `SealedPageTicket` at `vpage` returns `Some(old_ticket)` so `pager_bridge` immediately scrubs and returns `old_ticket.phys_frame_id` to the physical frame allocator—never decrypting superseded pre-copy rounds.
2. **Generation Retirement Drain (`Trekey(MARKER)`):** Maintains a per-`key_generation` RoaringBitmap (or intrusive count) of unfaulted `SealedPageTicket`s. If `MeshSessionMux` receives `Trekey(MARKER)` advancing RX keys from $g \to g+1$, `materialize_retiring_generation(g)` eagerly decrypts only the remaining unfaulted tickets from generation $g$ into `DecryptedReady` state so generation $g$ keys can be zeroized immediately.
3. **Abort Scrubbing:** If migration aborts at any point prior to `commit`, `abort_and_collect_frames()` drains every staged ticket for deterministic zeroization and physical frame release.

```rust
// ds/src/aead_pager.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Opaque physical 4 KiB frame token managed by `port/`'s frame allocator.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PhysFrameId(pub u64);

/// Cryptographic coordinates needed by `{x86_64,aarch64}/src/aead_fault.rs` to decrypt a single
/// 4 KiB page independently on `#PF` at ChaCha20 block counter `1 + 64 * pkt_page_idx`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SealedPageTicket {
    pub phys_frame: PhysFrameId,
    pub session_id: u32,
    pub key_generation: u32,
    pub seq_nonce: u64,
    pub pkt_page_idx: u16, // 0..63 within a <= 256 KiB BulkPage frame -> block_counter = 1 + 64 * i
    pub round: u16,
}

impl SealedPageTicket {
    /// RFC 9200 §6.2 independent per-page ChaCha20 starting block counter.
    #[inline]
    pub const fn chacha_block_counter(&self) -> u32 {
        1u32 + 64u32 * (self.pkt_page_idx as u32)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StagedSlotState {
    /// Ciphertext verified under 32B "r9 pkt mac"; awaiting first user `#PF` or generation drain.
    Sealed(SealedPageTicket),
    /// Materialized plaintext frame (e.g. after retiring key generation drain or Venti CAS bind).
    PlaintextReady(PhysFrameId),
}

/// Per-target-`Mm` staging index tracking pre-copied pages before and after cutover.
pub struct AeadStageTable {
    slots: BTreeMap<u64, StagedSlotState>,
    staged_count: u64,
    overwritten_count: u64,
}

impl AeadStageTable {
    pub const fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            staged_count: 0,
            overwritten_count: 0,
        }
    }

    pub fn staged_count(&self) -> u64 {
        self.staged_count
    }

    pub fn overwritten_count(&self) -> u64 {
        self.overwritten_count
    }

    /// Stages or overwrites `vpage_idx` (`vaddr >> 12`) with a MAC-verified sealed 4 KiB frame.
    /// Returns any superseded `PhysFrameId` so the caller scrubs and frees it immediately!
    pub fn stage_sealed_page(
        &mut self,
        vpage_idx: u64,
        ticket: SealedPageTicket,
    ) -> Option<PhysFrameId> {
        match self.slots.insert(vpage_idx, StagedSlotState::Sealed(ticket)) {
            Some(StagedSlotState::Sealed(old)) => {
                self.overwritten_count += 1;
                Some(old.phys_frame)
            }
            Some(StagedSlotState::PlaintextReady(old_frame)) => {
                self.overwritten_count += 1;
                Some(old_frame)
            }
            None => {
                self.staged_count += 1;
                None
            }
        }
    }

    /// Atomically claims a `SealedPageTicket` on first `#PF` (or retiring-generation drain).
    /// Once claimed and decrypted in-place via `aead_fault.rs`, caller commits `mark_plaintext_ready`.
    pub fn take_for_fault_decrypt(&mut self, vpage_idx: u64) -> Option<SealedPageTicket> {
        match self.slots.get(&vpage_idx).copied() {
            Some(StagedSlotState::Sealed(ticket)) => {
                self.slots
                    .insert(vpage_idx, StagedSlotState::PlaintextReady(ticket.phys_frame));
                Some(ticket)
            }
            _ => None,
        }
    }

    /// Collects all unfaulted `vpage_idx` entries still encrypted under `retiring_gen` so
    /// `port/src/pager_bridge.rs` decrypts them prior to scrubbing `retiring_gen` RX keys.
    pub fn collect_retiring_generation(&self, retiring_gen: u32) -> Vec<(u64, SealedPageTicket)> {
        let mut out = Vec::new();
        for (&vpage, &state) in &self.slots {
            if let StagedSlotState::Sealed(ticket) = state {
                if ticket.key_generation == retiring_gen {
                    out.push((vpage, ticket));
                }
            }
        }
        out
    }

    /// Drains all staged physical frames on migration abort/rollback so zero frames leak.
    pub fn abort_and_drain_all(&mut self) -> Vec<PhysFrameId> {
        let mut frames = Vec::with_capacity(self.slots.len());
        for (_, state) in core::mem::take(&mut self.slots) {
            match state {
                StagedSlotState::Sealed(t) => frames.push(t.phys_frame),
                StagedSlotState::PlaintextReady(f) => frames.push(f),
            }
        }
        self.staged_count = 0;
        frames
    }
}
```

### 3.2 Target Kernel Pager Bridge (`port/src/pager_bridge.rs` & `/proc/<pid>/aead_stage`)

To keep `migd` in unprivileged userspace while still achieving **zero-copy kernel DMA placement** when `migd --serve` runs on `NodeId_B`:
* `#p` exposes `/proc/<target_pid>/aead_stage` (`0o200`, valid only while `target_pid` is in `ProcMigState::Frozen` container-staging mode).
* When `migd --serve` binds `/<sid>/pages` or Splice-forwards an incoming `MeshLane::BulkPage` `Tstream` descriptor to `/proc/<target_pid>/aead_stage`, `port/src/pager_bridge.rs` hands the already MAC-verified `UninitializedFrame` array straight into `target_mm.aead_stage.stage_sealed_page(...)` without copying 4 KiB payloads out to `migd`'s user heap and back!
* *(Fallback compatibility path: if a local unit test writes raw plaintext `EXT_OBINARY` pages directly to `/proc/<target_pid>/mem` while `Frozen`, `pager_bridge` stages them as `StagedSlotState::PlaintextReady(frame)` so local intra-node test harnesses work identically.)*

> **Standing Rule Reminder:** Any edits in `port/src/pager_bridge.rs` and `port/src/devproc.rs` enforce `#![forbid(unsafe_code)]` and **require explicit owner diff review** before landing. `{x86_64,aarch64}/src/aead_fault.rs` dual-path cache-hot + non-temporal stores (`VMOVAPS` + `MOVNTDQ`/`SFENCE` on `x86_64`; `STP` + `STNP`/`DMB ISH` on `aarch64`) and SIMD/NEON register scrubs are already mandated by RFC 9200 §9.2 and verified against `UNSAFE-AUDIT.md`.

---

## 4. Pre-Copy Convergence Policy & 5-Phase FSM (`sys/src/cmd/migd/`)

### 4.1 Bounded Convergence & Anti-Thrashing Rules

Iterative pre-copy can stall indefinitely if a memory-intensive workload dirties RAM faster than network egress (`write_rate > link_bps`). `migd` enforces a deterministic, bounded convergence policy (`sys/src/cmd/migd/src/policy.rs`):

| Parameter | Default Value | Engineering Rationale |
|---|---|---|
| `MAX_PRECOPY_ROUNDS` | `8` | Caps worst-case network amplification on hostile memory mutators. |
| `STOP_AND_COPY_PAGE_THRESHOLD` | `256` pages (`1 MiB`) | At $10\text{ Gbps}$ ($1.25\text{ GB/s}$), $1\text{ MiB}$ transfers over `BulkPage` in **$\approx 0.8\text{ ms}$**, keeping total Phase 3+4 freeze time well below **15 ms**. |
| `DIVERGENCE_RATIO_Q8` | `230` ($0.90 \times 256$) | If `dirty_round[k] >= 0.90 * dirty_round[k-1]` for **2 consecutive rounds** (`stall_strikes == 2`), pre-copy stops wasting bandwidth on hot mutating pages and transitions immediately to Phase 3 (`trackdirty freeze`). |
| `BULK_BATCH_MAX_PAGES` | `64` pages (`256 KiB`) | Fits comfortably inside negotiated `msize` (`512 KiB` / `1 MiB`) while keeping per-packet Payload MAC latency $< 40\ \mu\text{s}$ and enabling contiguous virtual-page `Tstream` runs. |
| `CUTOVER_DEADLINE_NS` | `2_000_000_000` (`2 s`) | Carried in `EXT_DEADLINE` on Phase 3 & Phase 4 RPCs. If `NodeId_B` or `fossil01` stalls during freeze, `EXT_DEADLINE` cancels cleanly and `NodeId_A` executes `trackdirty thaw`! |

### 4.2 Complete `#![forbid(unsafe_code)]` Policy & Orchestrator (`sys/src/cmd/migd/`)

```text
sys/src/cmd/migd/
├── Cargo.toml
└── src/
    ├── main.rs        # CLI (`--serve` daemon mode + outbound request socket / `/srv/migctl`)
    ├── policy.rs      # Deterministic pre-copy convergence & contiguous run batcher
    ├── source.rs      # Outbound 5-phase FSM (Reads #p dirty/snap, streams BulkPage, thaw rollback)
    ├── target.rs      # Inbound 9P2000.aead session server (Stages aead_pager, runs Treclaim, thaws)
    └── discovery.rs   # Reads /n/dom/<dom>/services/cpu/mig/* & /srv/*_cpu_mig.status
```

#### `sys/src/cmd/migd/src/policy.rs`
```rust
// sys/src/cmd/migd/src/policy.rs
#![forbid(unsafe_code)]

pub const MAX_PRECOPY_ROUNDS: u32 = 8;
pub const STOP_AND_COPY_PAGE_THRESHOLD: u64 = 256; // 1 MiB = 256 * 4 KiB
pub const BULK_BATCH_MAX_PAGES: usize = 64;        // 256 KiB per Tstream BulkPage packet

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PreCopyDecision {
    /// Continue running workload and execute another `/proc/<pid>/dirty` pre-copy pass.
    ContinuePreCopy,
    /// Converged (`<= 256` dirty pages); enter `trackdirty freeze` for sub-15ms cutover.
    EnterStopAndCopyConverged,
    /// Workload write-rate exceeds convergence slope or hit round cap; enter freeze now.
    EnterStopAndCopyBounded,
}

#[derive(Copy, Clone, Debug)]
pub struct ConvergenceTracker {
    pub round: u32,
    pub prev_dirty_pages: Option<u64>,
    pub stall_strikes: u8,
    pub max_rounds: u32,
    pub page_threshold: u64,
}

impl ConvergenceTracker {
    pub const fn new() -> Self {
        Self {
            round: 0,
            prev_dirty_pages: None,
            stall_strikes: 0,
            max_rounds: MAX_PRECOPY_ROUNDS,
            page_threshold: STOP_AND_COPY_PAGE_THRESHOLD,
        }
    }

    pub fn evaluate_round(&mut self, dirty_pages: u64) -> PreCopyDecision {
        self.round = self.round.saturating_add(1);

        if dirty_pages <= self.page_threshold {
            return PreCopyDecision::EnterStopAndCopyConverged;
        }
        if self.round >= self.max_rounds {
            return PreCopyDecision::EnterStopAndCopyBounded;
        }

        if let Some(prev) = self.prev_dirty_pages {
            // Check `dirty_pages * 10 >= prev * 9` without floating-point arithmetic
            if dirty_pages.saturating_mul(10) >= prev.saturating_mul(9) {
                self.stall_strikes = self.stall_strikes.saturating_add(1);
                if self.stall_strikes >= 2 {
                    return PreCopyDecision::EnterStopAndCopyBounded;
                }
            } else {
                self.stall_strikes = 0;
            }
        }

        self.prev_dirty_pages = Some(dirty_pages);
        PreCopyDecision::ContinuePreCopy
    }
}

/// Contiguous run of dirty 4 KiB virtual pages (`[start_vpage .. start_vpage + count)`)
/// emitted as a single `Tstream` (`PAGE_ALIGNED = 1`) packet on `MeshLane::BulkPage`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtyPageRun {
    pub start_vpage: u64,
    pub page_count: usize, // 1..=BULK_BATCH_MAX_PAGES
}

/// Coalesces sorted dirty `vpage_idx` values from Phase M.2/M.3 Roaring containers into
/// contiguous `<= 64`-page (`256 KiB`) `BulkPage` DMA bursts.
pub fn coalesce_dirty_runs(sorted_vpages: &[u64]) -> Vec<DirtyPageRun> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < sorted_vpages.len() {
        let start = sorted_vpages[i];
        let mut count = 1usize;
        while (i + count) < sorted_vpages.len()
            && count < BULK_BATCH_MAX_PAGES
            && sorted_vpages[i + count] == start + (count as u64)
        {
            count += 1;
        }
        runs.push(DirtyPageRun {
            start_vpage: start,
            page_count: count,
        });
        i += count;
    }
    runs
}
```

#### `sys/src/cmd/migd/src/source.rs` (Fail-Safe Rollback Guard)
A critical safety rule in `source.rs` is **RAII Thaw-on-Drop Rollback**: as soon as `source.rs` writes `"trackdirty freeze"` to `/proc/<pid>/ctl`, it arms a `FreezeRollbackGuard` holding an open descriptor to `/proc/<pid>/ctl`.
* If **any** step in Phase 3 (final dirty delta read, `BulkPage` flush, `/proc/<pid>/snap` transfer) or Phase 4 (`NodeId_B`'s `Treclaim(LIVE_SWAP)` against `fossil01`, `da01` CRL check, or `EXT_DEADLINE` timeout) returns an error or EOF, `FreezeRollbackGuard::drop()` automatically writes `"trackdirty thaw"` + `"trackdirty stop"` to `/proc/<pid>/ctl` and `"abort rollback"` to `/n/mig_dst/<sid>/ctl`!
* Only after reading `"committed <remote_pid>"` on `MeshLane::Control` does `FreezeRollbackGuard::disarm_and_reap()` write `"kill"` to `/proc/<pid>/note` to reap the frozen source husk on `NodeId_A`.

```rust
// sys/src/cmd/migd/src/source.rs (Rollback Guard Excerpt)
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::Write;

pub struct FreezeRollbackGuard {
    pid: u32,
    proc_ctl: Option<File>,
    committed: bool,
}

impl FreezeRollbackGuard {
    pub fn freeze_now(pid: u32, mut proc_ctl: File) -> std::io::Result<Self> {
        proc_ctl.write_all(b"trackdirty freeze")?;
        proc_ctl.flush()?;
        Ok(Self {
            pid,
            proc_ctl: Some(proc_ctl),
            committed: false,
        })
    }

    /// Called ONLY after verified `committed <remote_pid>` ACK arrives on `MeshLane::Control`.
    pub fn commit_and_reap_source(mut self) -> std::io::Result<()> {
        self.committed = true;
        drop(self.proc_ctl.take());
        // Source husk never resumes on NodeId_A; reap cleanly via Plan 9 note
        fs::write(format!("/proc/{}/note", self.pid), b"kill")
    }
}

impl Drop for FreezeRollbackGuard {
    fn drop(&mut self) {
        if !self.committed {
            if let Some(mut ctl) = self.proc_ctl.take() {
                let _ = ctl.write_all(b"trackdirty thaw");
                let _ = ctl.flush();
                let _ = ctl.write_all(b"trackdirty stop");
                let _ = ctl.flush();
            }
        }
    }
}
```

---

## 5. Target Namespace, `StatelessCapV2` & `factotum` Re-Binding (`target.rs`)

When `NodeId_B` (`target.rs`) receives `/<sid>/snap` during Phase 3–4, it reconstructs the process environment in strict security order before issuing `thaw`:

1. **Step 1 — Irreversible Security Flags First:**
   Reads `ProcSnapHeader.proc_sec_flags`. If `PROC_SEC_RFNOLEGACY` is set, writes `"rfnolegacy"` to `/proc/<target_pid>/ctl` **first**, guaranteeing the target kernel refuses any `CHAN_UNTRUSTED_WIRE` mount or FD attachment during Steps 2–4. If `PROC_SEC_RFCKEY` is set, allocates a fresh hardware/MMU domain key for `target_pid`.
2. **Step 2 — Namespace Reconstruction (`/proc/<pid>/ns`):**
   Replays the canonical mount/bind table inside `target_pid`'s private `Pgrp`:
   * **Node-Local Synthetic Devices (`#c`, `#p`, `#s`, `/mnt/factotum`):** Bound directly to `NodeId_B`'s local devices. Crucially, `target_pid`'s `/mnt/factotum` binds to `NodeId_B`'s local `factotum` instance (carrying user capability context via `EXT_CAP_TOKEN`, while private `!priv` node keys never crossed the wire!).
   * **Mesh / Cluster Services (`/n/fossil`, `/n/venti`, `/n/dom`):** Bound via `NodeId_B`'s pooled `9P2000.aead` channels in `/srv/<server_node_hex>_*`.
3. **Step 3 — Three-Tier `Fgrp` File Descriptor Restoration:**
   * **`SnapFdPayload::Stateless { cap }` (`Immutable` `0x20` — 0 Network Packets!):** Installed directly into `target_pid`'s `Fgrp` with its preserved 64-bit `offset` and 36-byte `StatelessCapV2` (`128-bit` volume-scoped tag). Zero packets are sent to `venti01..03` or `fossil01`!
   * **`SnapFdPayload::Stateful { handle, lease_generation, volatility, .. }` (`Leased` `0x40` / `Volatile` `0x80` — 1 RTT per Server!):** Grouped by target server `NodeId`. `NodeId_B` dispatches **one** `Treclaim(LIVE_SWAP)` (`136`) packet per server on `MeshLane::Control` carrying the source-minted `handoff_proof`. Upon receiving `Rreclaim` (`RECLAIM_STATUS_COMMITTED`), `NodeId_B` installs each rotated `active_handle` + `inherited_lease_gen` + `offset` into `target_pid`'s `Fgrp`. (If any server returns `RECLAIM_STATUS_ABORTED_*`, `NodeId_B` immediately aborts cutover, scrubs `aead_pager`, and returns `Rerror` so `NodeId_A`'s `FreezeRollbackGuard` thaws the source process cleanly!)
   * **`SnapFdPayload::LocalSynthetic`:** Re-opens `#c/cons`, `#c/null`, or `#c/bintime` locally at matching `open_mode`.
4. **Step 4 — Venti CAS Segment Bindings (`SEG_FLAG_VENTI_BACKED`):**
   Any `DirtySegmentDesc` carrying `SEG_FLAG_VENTI_BACKED` and a 32-byte BLAKE3 `backing_score` (such as `SG_TEXT` executable code and read-only constants) is bound directly to `NodeId_B`'s local Venti/DRAM CAS `BackingStore`—enabling immediate 2 MiB hardware superpage promotion (`SuperpageResidency`) on `NodeId_B` with **zero bytes transferred over the migration link**!
5. **Step 5 — Thread `Ureg`/FPU Restore & `thaw`:**
   Restores architectural thread registers (`x86_64` or `aarch64`), replies `committed <target_pid>` to `NodeId_A` on `MeshLane::Control`, and wakes all target threads.

---

## 6. Operator CLI & Proactive Mesh Evacuation (`sys/src/cmd/migctl/`)

`sys/src/cmd/migctl/` is a compact `#![forbid(unsafe_code)]` `libstd_r9` command-line utility and drain watcher:

```text
Usage:
  migctl ls-targets                           # Lists Healthy cpu:mig peers from /n/dom & /srv/*.status
  migctl move <pid> --to <node_hex|auto>      # Live-migrates <pid> to explicit NodeId or best Healthy peer
  migctl status [<sid>]                       # Displays active/recent migration round & latency metrics
  migctl drain [--to <node_hex|auto>]         # Marks local node draining & evacuates all eligible user procs
  migctl watch-health --interval-ms 5000      # Proactive drain hook integrated with cmd/discover status
```

### Target Selection Rules (`--to auto` & `migctl drain`)
`migctl` reads `/n/dom/<domain>/services/cpu/mig/*` and `/srv/<node_hex>_cpu_mig.status` (maintained by `cmd/discover`):
1. **Strict Architecture Match:** Parses beacon attributes (`arch=x86_64` or `arch=aarch64`) and filters exclusively to `arch == std::env::consts::ARCH`.
2. **Health & CRL Gate:** Requires `/srv/<node_hex>_cpu_mig.status` to start with `healthy` (`0..30s` beacon freshness—never selecting an `unhealthy` or `dead` target!) and verifies `node_cert_serial` is absent from `/n/dom/<domain>/revoked.roar`.
3. **Group Capability & Headroom Score:** Filters targets whose `req_group` bitmask satisfies the caller's `MeshCert.groups_mask`, then ranks by highest advertised `ram_free_mb` and lowest `latency=` RTT from `.status`.
4. **Automatic Non-Migratable Exclusion on `drain`:** During `migctl drain`, kernel/system daemons flagged `PROC_SEC_PRIVATE | PROC_SEC_NOSWAP` (`factotum`, `migd`, `discover`, `beacon`, root `exportfs`) are automatically skipped while user compute tasks, `r9-infer` workers, and `user/r9sl` containers evacuate cleanly.

---

## 7. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.5a (`RED` — Host Unit Tests for `AeadStageTable` & `ConvergenceTracker`):**
   * Write unit tests in `ds/src/aead_pager.rs` verifying overwrite frame reclamation, `1 + 64 * pkt_page_idx` ChaCha20 block counter math, `collect_retiring_generation` for `Trekey(MARKER)`, and zero-leak `abort_and_drain_all`.
   * Write unit tests in `sys/src/cmd/migd/src/policy.rs` verifying `<= 256`-page convergence, 2-strike divergence bounding, 8-round hard ceiling, and `<= 64`-page contiguous run coalescing.
   * Confirm `cargo xtask test` fails (`RED`) against stubbed bodies.
2. **Step M.5b (`GREEN` — Land `ds/src/aead_pager.rs` & `port/src/pager_bridge.rs` + Owner Diff Review):**
   * Implement `AeadStageTable` in `ds/src/aead_pager.rs` and target `/proc/<pid>/aead_stage` zero-copy `UninitializedFrame` placement in `port/src/pager_bridge.rs` + `port/src/devproc.rs`.
   * **Pause for mandatory owner diff review on `port/src/pager_bridge.rs` and `port/src/devproc.rs`!**
   * Confirm `UNSAFE-AUDIT.md` remains 1:1 synchronized (zero new `unsafe` blocks in `ds/` or `port/`; `{x86_64,aarch64}/src/aead_fault.rs` unchanged).
3. **Step M.5c (`GREEN` — Build native `migd.elf` & `migctl.elf`):**
   * Land `sys/src/cmd/migd/` and `sys/src/cmd/migctl/`, register both in `xtask/src/std_build.rs`, and compile native static ELF64 for `x86_64` and `aarch64` (`cargo xtask std --program migd` & `--program migctl`).
4. **Step M.5d (`2x GREEN` — Symmetric 2-VM & 4-VM SMP QEMU Live Migration Gate):**
   * Implement `xtask/src/test_mig.rs` (`cargo xtask test-mig --arch x86-64` and `--arch aarch64`) orchestrating multi-node `-smp 2` QEMU guests over `virtio-net` via Phase M.1's `r9-cc` UNIX sockets, and run `2x GREEN` consecutively on both architectures.

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M5-G1** | `cargo xtask check` | Zero `unsafe` in `ds/src/aead_pager.rs`, `port/src/pager_bridge.rs`, `sys/src/cmd/migd/`, and `sys/src/cmd/migctl/`; `clippy -D warnings` clean; `UNSAFE-AUDIT.md` 1:1 lockstep; `migd.elf` and `migctl.elf` build cleanly as native static ELF64 for both `x86_64` and `aarch64`. | Host + `x86_64` & `aarch64` builds |
| **M5-G2** | `cargo xtask test` | 1. `aead_stage_overwrite_returns_superseded_phys_frame_without_decrypt`<br>2. `aead_stage_chacha_counter_matches_rfc9200_1_plus_64_idx`<br>3. `aead_stage_retiring_rekey_gen_collects_only_unfaulted_old_gen_tickets`<br>4. `aead_stage_abort_drains_100_percent_of_frames`<br>5. `migd_policy_converges_under_256_pages_and_bounds_divergent_mutator_in_2_strikes`<br>6. `migd_policy_coalesces_contiguous_vpages_into_64_page_256kib_bursts`<br>7. `migctl_target_selector_filters_arch_unhealthy_and_roaring_revoked_peers` | Host unit suite (`2x GREEN`) |
| **M5-G3** | `cargo xtask test-mig --arch x86-64`<br>`cargo xtask test-mig --arch aarch64` | Boots QEMU cluster (`fossil01`, `venti01`, `cpu01`, `cpu02`, each `-smp 2`, linked via `virtio-net` and controlled via `r9-cc`) and executes 5 end-to-end live-migration scenarios:<br>1. **Live Multi-Threaded (`RFMEM \| RFSTACK`) Migration + Lazy `#PF` Integrity:** `mig-workload.elf` runs 2 threads continuously updating a 16 MiB rolling BLAKE3 state buffer + holding an open `ExclusiveWrite` log on `fossil01` and a 36B `StatelessCapV2` handle on `venti01`. `migctl move <pid> --to <cpu02_hex>` pre-copies over `MeshLane::BulkPage`, cuts over in `< 15 ms` freeze time, resumes on `cpu02`, faults in pages lazily via `aead_fault.rs`, and completes 1,000 post-migration iterations with **bit-exact final BLAKE3 digest** on `fossil01`!<br>2. **Zero-RPC Venti & Zero-Revoke Fossil Pin:** Counters on `venti01` and `fossil01` confirm **0 handle-reopen RPCs** to `venti01` and **0 `Tlease_revoke` frames** from `fossil01`.<br>3. **In-Band `Trekey(MARKER)` Mid-Pre-Copy:** Forces `REKEY_AFTER_PACKETS = 32` during 16 MiB pre-copy; verifies `materialize_retiring_generation` drains generation-0 tickets before key scrub and `cpu02` faults all pages cleanly across generations 0 and 1.<br>4. **Mid-Cutover CRL Revocation Fail-Safe Rollback:** Injects `principal_uid` into `revoked.roar` right before Phase 4 `Treclaim(LIVE_SWAP)`; verifies `cpu02` aborts & scrubs 100% of `AeadStageTable` frames while `FreezeRollbackGuard` on `cpu01` thaws the original process with **zero interruption or memory corruption**!<br>5. **`RFNOLEGACY` & `factotum` Guard Pin:** Confirms migrated `RFNOLEGACY` process on `cpu02` still rejects `CHAN_UNTRUSTED_WIRE` mounts, and `migctl drain` skips `cpu01`'s local `factotum` (`Eperm`) while evacuating user tasks to `cpu02`. | Must pass `2x GREEN` on **both** `x86_64` (`q35 -smp 2`) and `aarch64` (`virt -smp 2`) |

---

## 8. Files Touched Summary

* `ds/src/aead_pager.rs` *(Extend with `AeadStageTable` overwrite coalescing, retiring-generation collector, and abort frame drain — `#![no_std]`, `#![forbid(unsafe_code)]`)*
* `port/src/pager_bridge.rs` & `port/src/devproc.rs` *(Wire `/proc/<target_pid>/aead_stage` zero-copy `BulkPage` `UninitializedFrame` placement and lazy `#PF` hook — `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `sys/src/cmd/migd/Cargo.toml` & `sys/src/cmd/migd/src/{main.rs,policy.rs,source.rs,target.rs,discovery.rs}` *(New — `#![forbid(unsafe_code)]` pure-Rust `libstd_r9` 9P2000.aead migration daemon)*
* `sys/src/cmd/migctl/Cargo.toml` & `sys/src/cmd/migctl/src/main.rs` *(New — `#![forbid(unsafe_code)]` operator & proactive `MeshBeaconV1` drain CLI)*
* `sys/src/cmd/mig-workload/` *(New — 2-thread `RFMEM | RFSTACK` rolling-BLAKE3 + Fossil/Venti live-migration verification binary)*
* `xtask/src/{std_build.rs,test_mig.rs,main.rs}` *(Register `migd`, `migctl`, `mig-workload` native-ELF64 builds + multi-VM QEMU harness)*
* `flake.nix` *(Add `.#gate-live-mig-x64` and `.#gate-live-mig-arm64`)*