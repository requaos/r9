# ADR-008 (Rev 2): Mesh-Native Live Process, `#G` Venus & `#V` MicroVM Migration + Pure-Rust `r9-cc` Cluster Harness

> **Media-mobility alignment (2026-12-29):** This ADR remains a broad proposed architecture, not proof that process/VM migration is “free” or that sealed staging, GPU/VM continuity, or remote rio is live. The NixOS/r9sl media program in `.planning/media-mobility/` reuses relevant contracts only after real-backend gates. It does not inherit M.6, M.8, plaintext general-purpose `migd`, or the full v9fs/network dependency chain as initial prerequisites.

* **Date:** 2026-12-08
* **Status:** Aligned & Proposed (Supersedes ADR-008 Draft v1; scheduled post-Phase 7 & Mesh/9P2000.aead consolidation)
* **Milestone Target:** Post-Phase 7 (`#G` Venus + `r9-gpui`/`rio`), Mesh Discovery (`cmd/beacon` + `cmd/discover`), and `#V` (`devvm.rs` / `user/r9sl`)
* **Baseline Context:** `requaos/r9` v3.1 (`9P2000.aead` RFC 9200, Mesh Service Discovery v1, `r9-venus` / `r9-gpui`, `r9SL` `#V`)
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, native static ELF64 via `rust-lld`, `#![forbid(unsafe_code)]` in `port/`, `ds/`, and `crypto/`, symmetric `x86_64` + `aarch64` gates, `UNSAFE-AUDIT.md` lockstep, owner diff review on `port/src/`)

---

## 1. Architectural Review of ADR-008 v1 Against Current Mesh / `#G` / `#V` Plans

Reviewing the original ADR-008 draft against our finalized **9P2000.aead RFC**, **Mesh Service Discovery & Permissions**, **`#G` (`r9-venus` / `r9-gpui` / `r9-infer`)**, and **`#V` (`r9SL` Virtual Machine Subsystem)** specifications surfaces **eight concrete drift points** that must be corrected before implementation:

| # | Area | ADR-008 v1 Assumption | Current Mesh / `#G` / `#V` Direction | Required Alignment in Rev 2 |
|---|---|---|---|---|
| **1** | **9P2000.aead Wire Envelope & Lanes** | Assumed single-MAC 28-byte header (`Tcompound`, `Tstream`, `Treclaim`) without lane separation or conditional page alignment. | **RFC 9200 (`9P2000.aead`)** uses a **two-stage MAC** (16B Header MAC `"r9 hdr mac"` + optional 32B Payload MAC `"r9 pkt mac"`), `FrameFlags` (`PAGE_ALIGNED`, `HAS_PAYLOAD`, `SOFT_MOUNT`), and **3 HKDF lanes** (`Control=0`, `Metadata=1`, `BulkPage=2`). | Route dirty RAM/VRAM/EPT transfers over `MeshLane::BulkPage` (`PAGE_ALIGNED = 1`, ChaCha20 block counter `1 + 64 * page_idx`) into `ds/src/aead_pager.rs` (`UninitializedFrame` zero-copy lazy fault decrypt). Route `Treclaim` cutover on `MeshLane::Control`. |
| **2** | **Volatility & Handle Encoding** | Placed `QTIMMUTABLE`, `QTLEASED`, `QTVOLATILE` inside `Qid.qtype`; mentioned widening `FidEntry.lease_gen` as an open item. | `EXT_QID_VOLATILITY` (`0x0004`) carries `class` (`0x20` Immutable, `0x40` Leased, `0x80` Volatile) + `lease_generation_le[8]` **outside** `Qid.qtype` (`D-27`). Handles split into 8B `StatefulHandle` (`ds/src/slab.rs`, `gen` `1..=65535`) and 36B `StatelessCap` (`EXT_STATELESS_CAP`, 128-bit volume tag). | Preserve `Qid.qtype` untouched. Migrate `StatelessCap` handles (e.g., `r9-infer` Venti model weights, `/bin`) with **zero server RPCs** (pure client FD restore). Batch-swap only `StatefulHandle` slots via `Treclaim`. |
| **3** | **Node Addressing, Auth & CRLs** | Hardcoded static hostnames (`cpu01` $\to$ `cpu02`, `/srv/gpuXX_gpu_1`) with no mesh discovery, capability tokens, or revocation checks. | **Mesh Discovery & Permissions**: 16B cryptographic `NodeId`, `/srv/{node_hex}_{res_class}_{res_instance}`, `/n/dom/{domain}/services/...`, 1-RTT `Noise_IKpsk2` via `factotum`, 152B `MeshCert` (`req_group` bitmask), `EXT_CAP_TOKEN`, and $O(1)$ `revoked.roar` CRLs. | `migd` advertises `cpu:mig` / `gpu:mig` / `vm:mig` via `cmd/beacon` (`req_group` gated), dials `/net/mesh!<dst_node_hex>!564`, authenticates via `factotum` `Noise_IKpsk2`, re-validates `EXT_CAP_TOKEN` + `revoked.roar` on `Treclaim`, and respects `cmd/discover` 30s/330s health states. |
| **4** | **Batch `Treclaim` vs. `Tcompound` Semantics** | Packed multi-handle atomic 2PC lease handoff inside `Tcompound`. | **RFC 9200 §6.3.1** restricts `Tcompound` to **NFSv4-style prefix execution** with *at most one state-mutating op* (no kernel-wide rollback), whereas **`Treclaim` / `Rreclaim` (`136`/`137`)** lives on `MeshLane::Control`. | Move atomic multi-handle `ClientSet::swap_client` out of `Tcompound` and into a dedicated **`Treclaim` Batch Cutover mode (`RECLAIM_FLAG_LIVE_SWAP`)** on `MeshLane::Control` (`136`/`137`), preserving `Tcompound`'s single-mutation invariant. |
| **5** | **`#G` Userspace Stack & GUI Presentation** | Referenced an unbuilt `venus-client-rs` crate and legacy `draw(3)` `GRES_BOUND_TO_DRAW3` host-blit degradation to `rio`. | Standardized on **`sys/src/lib/r9-venus/`** (shared-memory staging + command encoder), **`r9-gpui`** (6 embedded `.spv` pipelines), **`rio` GPUI compositor** (`ExternalVenusSurface` / `PolychromeSprite`), and **`r9-infer`** (`Tstream` `P0_CONTROL` activation rings + Venti CAS blobs). | Place the Vulkan creation-command shadow log (`*b"R9VR"`) in **`sys/src/lib/r9-venus/`** (`#![no_std]` + `alloc`) so `r9-gpui`, `r9-infer`, and `user/r9sl` all inherit `#G` mobility automatically. Rebind remote `rio` windows via `ExternalVenusSurface` / `Tstream` damage frames, and skip transferring Venti-backed immutable weight blobs (`R9_BLOB_VENTI_SCORE`). |
| **6** | **`#V` (`r9SL`) Virtualization Gap** | Completely omitted `#V` (`/dev/vm`) and `user/r9sl` Linux guest workloads, plus `CHAN_UNTRUSTED_WIRE` / `RFNOLEGACY` interaction. | **`r9SL` Plan**: `#V` (`port/src/devvm.rs`: `clone`, `ctl`, `mem`, `regs`, `wait`, `irq`), `segattach(SG_SHARED)` 4 GB guest RAM, EPT/Stage-2 tables, `legacy_9p.rs` (`CHAN_UNTRUSTED_WIRE`), and `r9-waybridge` Wayland per-window `gpu_res_id` binding. | Add **`#V` Live MicroVM Migration** (`user/r9sl` migrates cleanly alongside native processes): add `/dev/vm/<id>/dirty` (EPT/Stage-2 hardware dirty-bit harvest) + `pause`/`resume` in `devvm.rs`, preserve `CHAN_UNTRUSTED_WIRE` & `RFNOLEGACY` bitmasks across nodes, and re-bind `r9-waybridge` `ExternalVenusSurface` windows in `rio`. |
| **7** | **Architecture Parity (`x86_64`, `aarch64`, `riscv64`)** | Listed `x86_64`, `aarch64`, and `riscv64` MMU changes, while testing largely `q35` + `virt` asymmetrically. | **Viability Direction**: Freeze `riscv64` feature expansion until **`x86_64` and `aarch64` reach strict 1:1 parity** (including `aead_fault.rs` non-temporal stores, SIMD/NEON register scrubbing, and Stage-2/EPT dirty tracking). | Scope Rev 2 strictly to **symmetric `x86_64` + `aarch64`** (`riscv64` returns `Enodev` stub cleanly), enforcing `aead_fault.rs` cache-hot + non-temporal page placement and SIMD/NEON scrubbing on destination page-ins. |
| **8** | **Cluster Test Topology** | Assumed a standalone 9-node `r9mig` minimega namespace separate from the security/mesh harness. | **Mesh Permissions Test Spec** runs a canonical **12-node minimega topology** (`da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`) over `/net/mesh`. | Unify verification on the **12-node Mesh Testbed** using `r9-cc` over `/dev/virtio-ports/cc`, verifying `da01` CRL revocation mid-migration, zero-revoke `fossil01` lease handoff, `r9-infer` pipeline stage migration, and `r9SL` Linux Wayland window continuity on `term01`. |

---

## 2. Aligned Architecture & Core Design Decisions

```text
====================================================================================================
                  ALIGNED R9 MESH LIVE MIGRATION ARCHITECTURE (ADR-008 REV 2)
====================================================================================================

  [Source Node: NodeId_A (cpu01 / gpu01)]                 [Target Node: NodeId_B (cpu02 / gpu02)]
  ┌─────────────────────────────────────────┐             ┌─────────────────────────────────────────┐
  │ user/migd (ELF64, RFNOLEGACY-aware)     │             │ user/migd (discovered via MeshBeaconV1) │
  │  ├── #p: /proc/<pid>/{ctl,dirty,ns,fd}  │             │  ├── Pre-stages BackingStore slots      │
  │  ├── #G: /dev/gpu/<ctx>/{ctl,state.bin} │             │  ├── ds/aead_pager.rs (Lazy #PF Decrypt)│
  │  │       + r9-venus "R9VR" shadow log   │             │  ├── #G: Replays "R9VR" + Venti scores  │
  │  └── #V: /dev/vm/<id>/{ctl,regs,dirty}  │             │  └── #V: Restores EPT/Stage-2 + vCPUs   │
  └───────────────────┬─────────────────────┘             └───────────────────▲─────────────────────┘
                      │                                                       │
                      │  /net/mesh!<NodeId_B>!564 (9P2000.aead + Noise_IKpsk2)│
                      │  • Lane 0 (Control):  Migration FSM, Fence Cutover    │
                      │  • Lane 1 (Metadata): Namespace /proc/<pid>/ns, Fgrp  │
                      │  • Lane 2 (BulkPage): 4KB PAGE_ALIGNED Dirty RAM/VRAM │
                      └───────────────────────────┬───────────────────────────┘
                                                  │
                                                  ▼
                      ┌───────────────────────────────────────────────────────┐
                      │ Cluster Services (fossil01, venti01..03, da01, term01)│
                      │  • fossil01: Treclaim(LIVE_SWAP) on Control Lane      │
                      │              ClientSet::swap_client (0 Tlease_revoke) │
                      │  • venti01..03: 36B StatelessCap (0 RPCs to migrate!) │
                      │  • da01: O(1) revoked.roar check on target EXT_CAP    │
                      │  • term01 (rio GPUI): Rebinds ExternalVenusSurface    │
                      └───────────────────────────────────────────────────────┘
```

### 2.1 Zero-Syscall Userspace Orchestration (`sys/src/cmd/migd/`)
* **Closed Syscall Table Preserved:** All state inspection, dirty-bitmap harvesting, freeze barriers, and restoration run through synthetic files in `#p` (`/proc`), `#G` (`/dev/gpu`), `#V` (`/dev/vm`), `#s` (`/srv`), and `#M` (`9P2000.aead`). **Zero syscalls** are added to `sys/src/syscall.rs`.
* **Mesh Discovery & Group ACLs:** Nodes capable of accepting incoming workloads advertise via `cmd/beacon`:
  ```rc
  beacon -r cpu:mig -p 564 -t "arch=x86_64,ram_free=16G,venus,vmx" -g 0x0008 &
  ```
  `cmd/discover` authenticates peers via `factotum` (`Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3`), checks `/n/dom/<dom>/revoked.roar` in $O(1)$ time, and exposes live migration targets under `/n/dom/<dom>/services/cpu/mig/<node_hex>` and `/srv/<node_hex>_cpu_mig`.
* **Staged Health Integration:** If `cmd/discover` transitions a compute node to `Unhealthy` (30s beacon silence) or receives an administrative `drain` command, `migctl` can proactively evacuate processes to `Healthy` mesh peers sharing matching architecture (`arch=x86_64` or `arch=aarch64`) and `req_group` bitmasks before the 330s `Dead` reaper fires.

### 2.2 Safe `EXT_OBINARY` Wire Codecs & `9P2000.aead` Zero-Copy Paging
* **`#![forbid(unsafe_code)]` Codec Discipline:** All binary synthetic headers (`DirtyMapHeader`, `GpuStateHeader`, `VenusReplayHeader`, `VmStateHeader`, `TreclaimBatchHeader`) live in `port/src/migration_wire.rs`, aligned to 64-byte headers and 8-byte records, decoded strictly via checked `from_le_bytes` / `to_le_bytes` slices with zero pointer casts.
* **Two-Stage AEAD & Lazy Fault Decryption on Target:**
  1. Iterative pre-copy and stop-and-copy dirty pages stream over **`MeshLane::BulkPage`** with `FrameFlags::PAGE_ALIGNED | FrameFlags::HAS_PAYLOAD`.
  2. Target ingress validates the 16-byte Header MAC (`"r9 hdr mac"`) *before* allocating `UninitializedFrame` descriptors, stages sealed 4 KB ciphertext frames directly into `ds/src/aead_pager.rs`, and verifies the 32-byte Payload MAC (`"r9 pkt mac"`).
  3. **Instant Resume Latency:** When the migrated process or `#V` guest resumes on `NodeId_B`, it does **not** wait for bulk RAM decryption. Pages decrypt lazily on `#PF` at ChaCha20 block counter `1 + 64 * page_idx` via `{x86_64,aarch64}/src/aead_fault.rs` (writing the faulting 64B cache line hot into L1, streaming the remaining 4,032B via non-temporal stores `MOVNTDQ`/`STNP`, and scrubbing `ymm`/`NEON` registers before `iretq`/`eret`).

### 2.3 Security Invariants: `RFNOLEGACY`, `RFCKEY` & `revoked.roar`
* **`RFNOLEGACY` & `CHAN_UNTRUSTED_WIRE` Preservation:** `/proc/<pid>/status` and `ProcSnapHeader` export process security flags (`RFNOLEGACY`, `RFCKEY`, `noswap`, `private`).
  * Processes flagged `noswap` + `private` (such as `factotum` itself) **refuse migration with `Eperm`**—node-local cryptographic agents never leave their host! Migrated user processes automatically bind to the destination node's local `/mnt/factotum` carrying their user `EXT_CAP_TOKEN`.
  * If a migrating process holds `RFNOLEGACY`, the target kernel enforces `RFNOLEGACY` prior to attaching its reconstructed namespace, rejecting any `CHAN_UNTRUSTED_WIRE` (`legacy_9p.rs`) mounts.
* **Mid-Migration CRL Enforcement:** During cutover, both `NodeId_B` and `fossil01` check the workload's `EXT_CAP_TOKEN` serial against `/n/dom/<dom>/revoked.roar` in $O(1)$ time. If `da01` revoked the user or source node mid-flight, cutover aborts fail-closed and scrubs all pre-staged `UninitializedFrame` slots on `NodeId_B`.

---

## 3. Subsystem Specifications & Wire Layouts

### 3.1 `#p` Process & SMP Dirty-Page Snapshot (`/proc/<pid>/dirty` & `/proc/<pid>/snap`)

To avoid `ptrace` injection, `#p` (`port/src/devproc.rs`) exposes two `EXT_OBINARY`-capable control surfaces gated to the process owner (or `migd` holding matching `EXT_CAP_TOKEN` UID):

1. **`/proc/<pid>/ctl` Migration Verbs:**
   * `trackdirty start`: Clears hardware PTE dirty bits across the process `Mm` (and any `rfork(RFMEM)` thread group siblings) and enables dirty-bit accumulation into a `ds/` `RoaringBitmap` indexed by `vpage_idx = vaddr >> 12`.
   * `trackdirty freeze`: Stops all threads in the `RFMEM` group at a safe kernel syscall/fault boundary, issues a synchronous per-`Mm` SMP TLB shootdown IPI (`x86_64` `invlpg`/PCID shootdown; `aarch64` `TLBI VAE1IS` + `DSB ISH`), harvests final hardware PTE dirty bits, and transitions threads to `ProcState::Frozen`.
   * `trackdirty thaw`: Resumes local execution (used on migration abort/rollback so the source process continues uninterrupted).
2. **`/proc/<pid>/dirty` (Read with `EXT_OBINARY`):**
   Atomically harvests and clears accumulated dirty page indices since the last read, emitting a 64-byte `DirtyMapHeader` followed by a serialized `RoaringBitmap` of dirty 4 KB virtual page numbers:

```rust
// port/src/migration_wire.rs (#![forbid(unsafe_code)])
pub const R9_DIRTY_MAGIC: [u8; 8] = *b"R9DIRTY1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyMapHeader {
    pub magic: [u8; 8],          // 0..8:   *b"R9DIRTY1"
    pub arch_id: u16,            // 8..10:  1 = x86_64, 2 = aarch64
    pub flags: u16,              // 10..12: bit 0 = FROZEN_FINAL, bit 1 = HAS_SHARED_SEG
    pub generation: u32,         // 12..16: Monotonic dirty pass counter
    pub dirty_page_count: u64,   // 16..24: Cardinality of following RoaringBitmap
    pub roaring_byte_len: u32,   // 24..28: Exact byte length of Roaring payload
    pub proc_sec_flags: u32,     // 28..32: RFNOLEGACY | RFCKEY | PROC_PRIVATE | PROC_NOSWAP
    pub mm_epoch: u64,           // 32..40: Segment layout epoch (detects segattach/segbrk)
    pub _reserved: [u8; 24],     // 40..64: Zero-padded to 64 bytes
}
```

3. **`/proc/<pid>/snap` (Read/Write when `Frozen`):**
   Serializes architectural thread registers (`Ureg` + FPU/SIMD state for `x86_64` or `aarch64`), segment descriptors (`Text`, `Data`, `Bss`, `Stack`, `SG_SHARED`), open file table (`Fgrp` mapping FD numbers to mount paths, offsets, `StatefulHandle`s, or 36-byte `StatelessCap`s), and `/proc/<pid>/ns` mount operations.

---

### 3.2 Revoke-Free `Leased` & Zero-RPC `Immutable` Handoff (`Treclaim` `LIVE_SWAP`)

In ADR-008 v1, batch handle handoff was overloaded onto `Tcompound`. To comply with **RFC 9200 §6.3.1** (at most one mutating op per `Tcompound`), live handle migration uses **`Treclaim` (`136`) / `Rreclaim` (`137`)** on **`MeshLane::Control`** with `RECLAIM_FLAG_LIVE_SWAP = 0x0001`:

1. **`Immutable` (`0x20`) & `StatelessCap` Fast Path (0 Network Packets):**
   Any FD backed by a 36-byte `StatelessCap` (e.g., `/bin/*`, `r9-gpui` font files, or `r9-infer` Venti model weight slabs) carries its own 128-bit volume-scoped Keyed BLAKE3 tag (`mac_tag[16]`). `NodeId_B` installs the `StatelessCap` directly into the restored `Fgrp` with **zero RPCs** to `venti01..03` or `fossil01`.
2. **`Leased` (`0x40`) & `StatefulHandle` Atomic Swap (1 RTT on `MeshLane::Control`):**
   * Source `migd` collects all active `StatefulHandle`s targeting a given server (`fossil01`, remote `#G`, etc.) and mints a one-time 32-byte `handoff_proof = Keyed_BLAKE3(cap_token, "r9 live fid swap", src_node_id || dst_node_id || batch_nonce_le)`.
   * Target `migd` on `NodeId_B` sends a single `Treclaim` (`RECLAIM_FLAG_LIVE_SWAP`) packet on `MeshLane::Control` containing `TreclaimBatchHeader` + `N` `ReclaimSwapEntry` records (`8B` `StatefulHandle` + `8B` `lease_generation`).
   * **Deadlock-Free Two-Phase Lock Ordering (`port/src/reclaim_batch.rs`):**
     `fossil01` sorts all entries in the batch deterministically by `(shard_id, slot_idx)` for `FidTable` shards and by ascending `qid_path` for `LeaseRecord` TPHT buckets:
     * *Phase 1 (Validate):* Verifies `EXT_CAP_TOKEN` against `revoked.roar`, checks `handoff_proof`, confirms every `StatefulHandle` matches `OCCUPIED`, `gen`, `epoch`, and `owning_client == src_client_id`, and checks `lease_generation`. If any entry fails, returns `Rerror` with zero state mutated.
     * *Phase 2 (Commit):* Updates `slot.client_id = dst_client_id` in the 64B seqlock slab and executes `ClientSet::swap_client(src_client_id, dst_client_id)` across `Single`, `Inline`, or `Roaring` reader/writer sets **without bumping `lease_generation` and without emitting a single `Tlease_revoke` callback** to third-party readers (`cpu03`).

```rust
// port/src/lease.rs (#![forbid(unsafe_code)])
impl ClientSet {
    /// Atomically replaces `old_client` with `new_client` in-place.
    /// Zero heap allocations; handles duplicate presence if `new_client` already holds SharedRead.
    pub fn swap_client(&mut self, old_client: u32, new_client: u32) -> bool {
        if old_client == new_client {
            return self.contains(old_client);
        }
        match self {
            ClientSet::Empty => false,
            ClientSet::Single(id) if *id == old_client => {
                *id = new_client;
                true
            }
            ClientSet::Single(_) => false,
            ClientSet::Inline { count, ids } => {
                let n = *count as usize;
                let mut old_pos = None;
                let mut new_exists = false;
                for (i, slot) in ids[..n].iter().enumerate() {
                    if *slot == old_client { old_pos = Some(i); }
                    if *slot == new_client { new_exists = true; }
                }
                match (old_pos, new_exists) {
                    (Some(idx), false) => { ids[idx] = new_client; true }
                    (Some(idx), true) => {
                        // Target node already held SharedRead; compact inline array
                        ids[idx] = ids[n - 1];
                        ids[n - 1] = 0;
                        *count -= 1;
                        if *count == 1 { *self = ClientSet::Single(ids[0]); }
                        true
                    }
                    (None, _) => false,
                }
            }
            ClientSet::Roaring(bmap) => {
                if bmap.remove(old_client) {
                    bmap.insert(new_client);
                    true
                } else {
                    false
                }
            }
        }
    }
}
```

---

### 3.3 `#G` VirtIO-GPU Venus Migration Aligned with `r9-venus`, `r9-gpui` & `r9-infer`

`#G` workloads now fall into three concrete architectural patterns across our plans, all unified by **`sys/src/lib/r9-venus/`**:

1. **Pattern A — Remote Mounted `#G` (e.g., `r9-infer` Stage 2 at `/n/node2/dev/gpu` or Mesh `/srv/<hex>_gpu_compute`):**
   * The GPU hardware resides on a stationary remote node; the migrating process only holds `9P2000.aead` channels to `/dev/gpu/<ctx>/{ctl,cmd,blob,fence}` and an active `Tstream` (`EXT_STREAM_PRIO = P0_CONTROL`) activation ring.
   * **Action:** `migd` performs a `Treclaim(LIVE_SWAP)` on the remote `#G` `exportfs` server! VRAM blobs, pipelines, KV-caches, and SPIR-V shaders stay completely untouched in the remote GPU's VRAM while compute orchestration seamlessly hops from `cpu01` to `cpu02`.
2. **Pattern B — Local `#G` Compute Migration (`gpu01` $\to$ `gpu02`, e.g., `r9-infer` Stage 1):**
   * Writing `freeze` to `/dev/gpu/<ctx>/ctl` blocks new `/cmd` writes, submits a barrier VirtIO fence on `ctrl_vq`, and waits on `fence_rendezvous`.
   * Kernel `/dev/gpu/<ctx>/state.bin` (`*b"R9GS"`) emits context metadata, VirtIO 1.2 feature mask (`VIRGL | RESOURCE_BLOB | CONTEXT_INIT`, `CAPSET_VENUS = 4`), `next_fence_id`, and active blob descriptors.
   * **`r9-venus` Shadow Creation Ring (`*b"R9VR"` in `sys/src/lib/r9-venus/src/replay.rs`):** Because `#G` intentionally keeps Vulkan parsing out of `port/`, `r9-venus` records idempotent object-creation packets (`vkCreateDevice`, `vkCreateShaderModule` for `.spv`, `vkCreateComputePipelines` / `vkCreateGraphicsPipelines`, `vkAllocateMemory`, `vkBindBufferMemory`) in a compact userspace ring buffer mapped in an `SG_SHARED` segment (automatically pruning destroyed handles).
   * **Venti CAS Zero-Copy Optimization (`R9_BLOB_VENTI_SCORE`):** When `r9-infer` stages immutable model weights from Venti into `/dev/gpu/<ctx>/blob`, `r9-venus` tags that blob descriptor in `R9VR` with its 32-byte BLAKE3 Venti score! On migration from `gpu01` $\to$ `gpu02`, `migd` **skips copying multi-gigabyte model weights over the migration link**—`gpu02` streams the `QTIMMUTABLE` weight blocks straight from local DRAM cache or `venti01..03` while `migd` transfers only mutable KV-cache and SSBO blobs over `MeshLane::BulkPage`!
   * Target `devgpu.rs` seeds `fence_counter = next_fence_id` via `ctl` (`setfence <u64>`) and installs a compact `GpuResRemapTable` (`old_res_id -> new_res_id`) so migrated userland pointers and command encoders require zero patching.
3. **Pattern C — Local `#G` Graphical `r9-gpui` / `rio` Window Migration:**
   * When an `r9-gpui` app (such as `acme` or `chat-rs`) migrates off `term01` onto a compute node `cpu02` while keeping its window displayed on `term01`'s `rio` compositor:
   * Its `/dev/wsys/<win_id>/{mouse,cons,wctl,label}` channels remain mounted over `9P2000.aead` back to `term01`.
   * Instead of local host-to-host VRAM `ExternalVenusSurface` blitting on `term01`, `R9VenusWindow` on `cpu02` switches cleanly to streaming damage-rect frames over a `9P2000.aead` `Tstream` channel into `term01`'s `ExternalVenusSurface` staging blob (and promotes back to zero-copy local `gpu_res_id` binding if migrated back to `term01`).

---

### 3.4 `#V` (`r9SL`) Live MicroVM & Seamless Wayland Guest Migration

Because `user/r9sl` is a pure-Rust `libstd_r9` userspace process whose 4 GB guest RAM is backed by a `segattach(SG_SHARED)` mapping of `/dev/vm/<id>/mem` and whose devices are synthetic files, aligning `#V` with ADR-008 gives Plan r9 **live Linux VM migration for free** with three small additions to `port/src/devvm.rs` and the arch hypervisor traits:

1. **Kernel `#V` Migration Hooks (`port/src/devvm.rs` & `{x86_64,aarch64}/src/vmm.rs`):**
   * **`/dev/vm/<id>/ctl` Verbs:**
     * `trackdirty start`: Enables hardware EPT PML / dirty bits (`x86_64` VMX EPT / SVM NPT) or Stage-2 DBM/AF dirty tracking (`aarch64` `VTCR_EL2` / `VTTBR_EL2`).
     * `vcpu pause all`: Asserts an immediate host-exit IPI across all running vCPU threads, drains pending `/dev/vm/<id>/wait` exits, and snapshots architectural interrupt controller state (virtual LAPIC/IOAPIC on `x86_64`, VGICv3 on `aarch64`).
     * `vcpu resume all`: Resumes vCPUs after state load on the target node.
   * **`/dev/vm/<id>/dirty` (`EXT_OBINARY`):** Uses the exact same `DirtyMapHeader` + `RoaringBitmap` wire codec from `port/src/migration_wire.rs` to harvest dirty 4 KB Guest Physical Address (`GPA >> 12`) frames synchronized with `INVEPT` (`x86_64`) or `TLBI IPAS2E1IS` (`aarch64`).
   * **`/dev/vm/<id>/regs` (`EXT_OBINARY`):** Already supports binary vCPU register + system CSR (`CR0/3/4/EFER/MSRs` or `SCTLR_EL1/TTBR0_EL1/TTBR1_EL1/MAIR_EL1`) read/write; extended with a 64B `VmStateHeader` (`*b"R9VMSNP1"`) capturing in-kernel virtual IRQ/timer state.
2. **Bidirectional 9P & `RFNOLEGACY` Continuity:**
   * Host-to-Guest (`virtio-9p` via `port/src/legacy_9p.rs`): Because `user/r9sl` translates guest `9P2000.L` FIDs to host `9P2000.aead` channels, `migd` migrates `user/r9sl`'s host `Fgrp` via `Treclaim(LIVE_SWAP)` while `user/r9sl`'s in-memory `virtio-9p` FID map moves inside `user/r9sl`'s own `DirtyMapHeader` process pages! The Linux guest kernel sees **zero `v9fs` mount interruption**.
   * Guest-to-Host (`/srv/r9sl_vsock` mounted at `/n/linux`): Tagged `CHAN_UNTRUSTED_WIRE`. Any host processes with `RFNOLEGACY` remain isolated on `NodeId_B`.
3. **Seamless `r9-waybridge` GUI Continuity:**
   * Inside the Linux guest, `r9-waybridge` continues talking to `user/r9sl` over emulated `virtio-vsock`. When `user/r9sl` moves to `NodeId_B`, its `/dev/wsys/<win_id>` connection to `rio` on `term01` stays open via `9P2000.aead`, transitioning guest `xdg_toplevel` surfaces smoothly to `Tstream` damage updates without closing Firefox or VS Code windows in `rio`.

---

### 3.5 Pure-Rust `r9-cc` minimega Guest Responder (`sys/src/cmd/r9-cc/`)

Preserved and tightened from ADR-008 v1 to power the **12-node Mesh Verification Harness** without Go `miniccc`:
* **Kernel Transport (`port/src/devvirtioport.rs`):** Safe `#![forbid(unsafe_code)]` VirtIO Multiport Console driver built on `port/src/virtio.rs`'s `CommonCfg`/`RingMem` index-arena idiom, exposing named host-to-guest ports at `/dev/virtio-ports/<name>` (specifically `/dev/virtio-ports/cc`).
* **Userspace Daemon (`sys/src/cmd/r9-cc/`):** Pure-Rust `libstd_r9` binary (`#![forbid(unsafe_code)]`, compiled and linked as native static ELF64 via `rustc` + `rust-lld`).
  * Speaks minimega `vm cc` length-prefixed TLV packets **and** newline-delimited JSON frames (for standalone `cargo xtask test-mig` 2-node QEMU socket runs without requiring a full minimega host daemon).
  * Rejects `../` path traversal, stages `vm cc copy` files under `/tmp/miniccc/files/`, spills commands $> 96$ bytes to `/tmp/miniccc/cmd_<id>.rc` (respecting `r9`'s 128-byte per-arg `exec` limit), and runs with clean namespace inheritance so `vm cc cpu01 exec rc -c /sys/src/tests/mesh_mig_test.rc` works identically across `x86_64` and `aarch64`.

---

## 4. End-to-End 5-Phase Live Migration Protocol (`migd`)

```text
Source migd (NodeId_A)                   Target migd (NodeId_B)                 fossil01 / da01 / rio
        │                                          │                                      │
        ├── 1. Noise_IKpsk2 (factotum) ───────────►│ (Verify MeshCert, req_group,         │
        │      over /net/mesh!<NodeId_B>!564       │  & /n/dom/<dom>/revoked.roar O(1))   │
        │                                          │                                      │
        ├── 2. Pre-Copy Loop (Running):            │                                      │
        │      • echo "trackdirty start" > ctl     │                                      │
        │      • Read /proc/<pid>/dirty (+ #V)     │                                      │
        │      • Stream 4KB pages on BulkPage ────►│ Stage sealed ciphertext directly into│
        │        (PAGE_ALIGNED=1, until < 256 pgs) │ ds/aead_pager.rs UninitializedFrames │
        │                                          │                                      │
        ├── 3. Quiesce & Stop-and-Copy (< 15 ms):  │                                      │
        │      • /dev/vm/<id>/ctl "vcpu pause all" │                                      │
        │      • /dev/gpu/<ctx>/ctl "freeze"       │                                      │
        │      • /proc/<pid>/ctl "trackdirty freeze" (Synchronous SMP TLB Shootdown IPI)  │
        │      • Stream final dirty delta ────────►│ Commit final BulkPage frames         │
        │      • Stream /proc/<pid>/snap + R9GS/VR►│ Replay R9VR + bind Venti CAS scores  │
        │                                          │                                      │
        │                                          ├── 4. Treclaim(LIVE_SWAP) on Control ►│
        │                                          │      • Verify EXT_CAP_TOKEN & CRL    │
        │                                          │      • ClientSet::swap_client        │
        │                                          │      • 0 Tlease_revoke emitted!      │
        │                                          │      • Rebind rio ExternalVenusSurf  │
        │                                          │                                      │
        │◄───── 5. Cutover COMMIT ACK (Control) ───┤ Resume threads / vCPUs immediately!  │
        │      • Reap frozen source proc/#G/#V     │ (Pages decrypt lazily on first #PF)  │
```

* **Fail-Safe Rollback Guarantee:** Until Step 5 (`COMMIT ACK`) is verified on `MeshLane::Control`, the source process, `#G` context, and `#V` container remain intact in `Frozen` state on `NodeId_A`. Any network partition, `EXT_DEADLINE` expiry, MAC failure, or `revoked.roar` rejection before Step 4 commit aborts `NodeId_B` (scrubbing staged `UninitializedFrame`s) and writes `trackdirty thaw` / `unfreeze` / `vcpu resume all` on `NodeId_A` with zero data loss.

---

## 5. Implementation Landing Map & Standing Rules Checklist

| Phase | Subsystem | Target Path(s) | Safety & Architecture Contract | Owner Diff Review? |
|---|---|---|---|---|
| **M.1** | `r9-cc` & VirtIO Console Port | `port/src/devvirtioport.rs`, `sys/src/cmd/r9-cc/` | `#![forbid(unsafe_code)]` (`CommonCfg`/`RingMem`); native static ELF64 on `x86_64` + `aarch64` | **Yes** (`devvirtioport.rs` in `port/src/`) |
| **M.2** | Safe `EXT_OBINARY` Migration Wire Codecs | `port/src/migration_wire.rs` | `#![forbid(unsafe_code)]`; 64B headers, bounds-checked LE codecs | **Yes** (`port/src/`) |
| **M.3** | `#p` Dirty Tracking, Freeze & SMP Shootdown | `port/src/devproc.rs`, `{x86_64,aarch64}/src/mmu.rs` | `port/` `#![forbid(unsafe_code)]`; symmetric `x86_64` + `aarch64` shootdown audited in `UNSAFE-AUDIT.md` | **Yes** (`devproc.rs` in `port/src/`) |
| **M.4** | Revoke-Free `Treclaim(LIVE_SWAP)` & `ClientSet` | `port/src/lease.rs`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs` | `#![forbid(unsafe_code)]`; sorted 2PL over `ds/src/slab.rs` shards + `LeaseRecord` TPHT | **Yes** (`port/src/`) |
| **M.5** | `migd` / `migctl` + `ds/aead_pager.rs` Target Staging | `sys/src/cmd/migd/`, `sys/src/cmd/migctl/`, `ds/src/aead_pager.rs` | `#![forbid(unsafe_code)]`; `MeshBeaconV1` integration, `BulkPage` zero-copy lazy `#PF` decrypt | No (`ds/` & `sys/src/cmd/`; `port/src/pager_bridge.rs` hook requires review) |
| **M.6** | `#G` `devgpu.rs` Freeze + `r9-venus` `R9VR` & Venti Blobs | `port/src/devgpu.rs`, `sys/src/lib/r9-venus/src/replay.rs`, `sys/src/lib/r9-gpui/` | `#![forbid(unsafe_code)]` in `port/`; `R9_BLOB_VENTI_SCORE` CAS skip; `rio` `Tstream` surface fallback | **Yes** (`devgpu.rs` in `port/src/`) |
| **M.7** | `#V` (`r9SL`) EPT/Stage-2 Dirty Tracking & Pause | `port/src/devvm.rs`, `{x86_64,aarch64}/src/vmm.rs`, `user/r9sl/` | `port/` `#![forbid(unsafe_code)]`; `INVEPT` (`x86_64`) + `TLBI IPAS2E1IS` (`aarch64`) in `UNSAFE-AUDIT.md` | **Yes** (`devvm.rs` in `port/src/`) |
| **M.8** | `xtask` & 12-Node minimega Verification Gates | `xtask/src/test_mig.rs`, `gates/minimega/cluster_mig.mm`, `tests/mesh_mig_test.rc` | `#![forbid(unsafe_code)]`; runs symmetrically on `q35` (`x86_64`) and `virt` (`aarch64`) | No |

---

## 6. Verification & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

Every phase above follows strict test-first progression and must pass twice consecutively (`2x GREEN`) on both **`x86_64`** and **`aarch64`**:

1. **Gate 1 — Workspace Safety, Lint & `UNSAFE-AUDIT.md` Parity (`cargo xtask check`):**
   * Zero `unsafe` blocks across `port/`, `ds/`, `crypto/`, `sys/src/lib/r9-venus/`, `sys/src/cmd/migd/`, `sys/src/cmd/migctl/`, and `sys/src/cmd/r9-cc/`.
   * 1:1 line-number and invariant match in `UNSAFE-AUDIT.md` for `{x86_64,aarch64}/src/mmu.rs` (per-`Mm` TLB shootdown) and `{x86_64,aarch64}/src/vmm.rs` (EPT/Stage-2 dirty harvest).
2. **Gate 2 — Host Unit & Protocol Pins (`cargo xtask test` & `cargo xtask test-9p`):**
   * `mig_wire_roundtrip_rejects_truncated_and_misaligned_frames`: Exercises `DirtyMapHeader`, `GpuStateHeader`, `VenusReplayHeader`, `VmStateHeader`, and `TreclaimBatchHeader`.
   * `reclaim_live_swap_concurrent_shards_zero_deadlock_and_zero_revoke`: 16-thread host stress test executing overlapping `Treclaim(LIVE_SWAP)` batches across `Single`, `Inline`, and `Roaring` `ClientSet` states; asserts **0 `Tlease_revoke` frames** and **0 `lease_generation` bumps**.
   * `reclaim_live_swap_aborts_immediately_on_roaring_crl_revocation`: Asserts `da01` CRL insertion into `revoked.roar` blocks cutover in $O(1)$ and leaves source ownership intact.
   * `r9_cc_protocol_pin`: Verifies TLV/JSON framing, `../` path rejection, and $> 96$-byte script spilling to `/tmp/miniccc/cmd_<id>.rc`.
3. **Gate 3 — Symmetric 2-Node SMP QEMU Gate (`cargo xtask test-mig --arch x86_64` & `--arch aarch64`):**
   * Boots two 2-CPU (`-smp 2`) QEMU guests connected via `virtio-net` and controlled over host UNIX sockets via `/dev/virtio-ports/cc` + `r9-cc`.
   * Runs an `rfork(RFMEM)` multi-threaded memory mutator on CPU 1 while `migd` pre-copies and freezes from CPU 0 across `NodeId_A` $\to$ `NodeId_B` over `9P2000.aead` `MeshLane::BulkPage`.
   * Verifies continuous BLAKE3 memory rolling checksums after lazy `#PF` decryption on `NodeId_B`, confirms `RFNOLEGACY` survival, and verifies `factotum` (`noswap` + `private`) migration refusal (`Eperm`).
4. **Gate 4 — 12-Node minimega Mesh Cluster Gate (`scripts/run_cluster_tests.sh --suite mig`):**
   * **4a. Zero-Revoke `fossil01` Lease Handoff & Zero-RPC Venti Mobility:** Live-migrates a worker holding an open `SharedRead` lease on `fossil01` and a 64 MB `StatelessCap` read handle on `venti01` from `cpu01` $\to$ `cpu02` while `cpu03` concurrently reads the same `fossil01` file; OpenvSwitch `pcap` capture on `cpu03` and `venti01` proves **0 `Tlease_revoke` packets to `cpu03`** and **0 handle-migration packets to `venti01`**.
   * **4b. `r9-infer` `#G` Venus Compute + Venti Score Skip:** Live-migrates Stage 1 of a 2-node `r9-infer` pipeline (`gpu01` $\to$ `gpu02`) mid-token generation; verifies `R9_BLOB_VENTI_SCORE` reloads immutable model weights from Venti/cache without copying weight blobs over the migration wire, maintains `fence_counter` monotonicity, and produces bit-identical sampled token IDs.
   * **4c. `#V` (`r9SL`) Live Linux Guest & `rio` Window Continuity:** Live-migrates a running `user/r9sl` Linux microVM (`cpu01` $\to$ `cpu02`) hosting a Wayland app bridged via `r9-waybridge` onto `term01`'s `rio` GPUI desktop; verifies unbroken Linux guest uptime, intact `/mnt/r9` `v9fs` mount, and uninterrupted `ExternalVenusSurface` window rendering on `term01`.

---

## 7. Consequences & Trade-Offs

* **Architectural Cohesion:** Live migration is no longer a standalone post-hoc subsystem; it directly composes `MeshBeaconV1` discovery, `factotum` `Noise_IKpsk2` + `revoked.roar` security, `9P2000.aead`'s 3-lane `BulkPage` zero-copy `ds/aead_pager.rs` fault path, `r9-venus` / `r9-gpui` / `r9-infer` `#G` abstractions, and `#V` `r9SL` microVMs.
* **Sub-15ms Cutover via Lazy Decryption & Venti CAS Deduplication:** Deferring 4 KB page decryption to `#PF` on the target node and skipping `QTIMMUTABLE` Venti weight blobs (`R9_BLOB_VENTI_SCORE`) slashes both cutover freeze latency and network bandwidth for LLM/GPU workloads.
* **Explicit Constraints:**
  * Cross-architecture live migration (`x86_64` $\leftrightarrow$ `aarch64`) is explicitly out of scope; `migd` filters target `MeshBeaconV1` `attributes` by matching `arch=`.
  * Local `#G` state replay requires applications to talk to `/dev/gpu` through `sys/src/lib/r9-venus/` so the `*b"R9VR"` creation shadow ring is populated (already satisfied by `r9-gpui`, `rio`, `r9-infer`, and `user/r9sl`).