# Phase M.6: `#G` VirtIO-GPU Venus Freeze, `r9-venus` `R9VENUS1` Shadow Replay, Venti Weight CAS Skip & `rio` GPUI `ExternalVenusSurface` Mobility

> **Media-mobility alignment (2026-12-29):** The NixOS/r9sl vertical playback program is coordinated by `.planning/media-mobility/OUTLINE.md` and `DEPENDENCIES.md`. It deliberately uses software Wayland SHM and does **not** depend on this M.6 phase. This document's `ExternalVenusSurface`/remote-damage work remains broader future GPU/remote-presentation work and is not evidence of per-window mobility. Agents implementing the media window lease must not create a competing protocol here; continuous remote presentation is a later shared integration.

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.6 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:**
  * **Phase M.2:** `port/src/migration_wire.rs` (`GpuStateHeader`, `GpuResourceDesc`, `VenusReplayHeader`, `VenusReplayRecordHdr`, `GRES_FLAG_VENTI_SCORE`, `GRES_FLAG_RIO_SURFACE`)
  * **Phase M.3 & M.4:** `#p` `SG_SHARED` dirty-page snapshots & `Treclaim(LIVE_SWAP)` on `MeshLane::Control`
  * **Phase M.5:** `sys/src/cmd/migd/` 5-phase pre-copy & cutover state machine + `ds/src/aead_pager.rs`
  * **Phase GPUI.0..2 & `r9-infer`:** `port/src/devgpu.rs` (`#G` VirtIO-GPU Venus Capset 4), `sys/src/lib/r9-venus/`, `sys/src/lib/r9-gpui/`, `sys/src/cmd/rio/`, and `sys/src/cmd/infer/`
* **Unlocks:**
  * Live migration of `r9-infer` LLM pipeline stages across GPU compute nodes (`gpu01` $\to$ `gpu02`) **without copying multi-gigabyte Venti model weight blobs over the wire**
  * Seamless remote/local display transition for `r9-gpui` applications (`acme`, `chat-rs`) migrating off `term01` onto `cpu02` while remaining visible inside `term01`'s `rio` GPUI desktop
  * **Phase M.7 (`#V` `r9SL`):** Shared `#G` resource remapping foundation for `user/r9sl` VirtIO-GPU & `r9-waybridge` Wayland windows
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, zero Vulkan parser bloat in `port/`, `#![no_std]` + `#![forbid(unsafe_code)]` in `port/` & `sys/src/lib/r9-venus/`, symmetric `x86_64` + `aarch64` parity, `UNSAFE-AUDIT.md` lockstep, **owner diff review required on `port/src/devgpu.rs`**)

---

## 1. Architectural Scope & Three `#G` Mobility Patterns

In ADR-008 v1, `#G` migration referenced an unbuilt `venus-client-rs` library and legacy `draw(3)` `GRES_BOUND_TO_DRAW3` host-blit degradation. Under our consolidated **GPUI (`r9-venus` + `r9-gpui` + `rio`)** and **Distributed `r9-infer`** architectures, every GPU client in Plan r9 speaks to `/dev/gpu/<ctx>/{ctl,cmd,blob,fence}` through **`sys/src/lib/r9-venus/`**, and `port/src/devgpu.rs` deliberately treats VirtIO-GPU Venus (`VIRTIO_GPU_CAPSET_VENUS = 4`) command streams as opaque binary payloads so no multi-megabyte Vulkan state machine ever enters the kernel.

Phase M.6 preserves that strict kernel-mechanism / userspace-policy boundary while supporting all **three `#G` workload patterns** uniformly:

| Pattern | Workload Example | Where Physical `#G` Lives | How `migd` Migrates It in Phase M.6 | Wire Cost for GPU State |
|---|---|---|---|---|
| **Pattern A: Remote Mounted `#G`** | `r9-infer` orchestrator on `cpu01` driving Stage 2 at `/n/node2/dev/gpu` (or `/srv/<hex>_gpu_compute`) | Stationary on `node2` | **Zero GPU freeze or replay!** `/n/node2/dev/gpu/<ctx>/*` FDs are `9P2000.aead` `StatefulHandle`s; Phase M.4 `Treclaim(LIVE_SWAP)` swaps FID ownership from `cpu01` $\to$ `cpu02` in 1 RTT on `MeshLane::Control`. | **0 VRAM bytes** (`< 1 KiB` Control packet) |
| **Pattern B: Local `#G` Compute Migration** | `r9-infer` Stage 1 (`Layers 0..15`) migrating from `gpu01` $\to$ `gpu02` | Moves from `gpu01` `#G` to `gpu02` `#G` | 1. Kernel `devgpu.rs` freezes `/cmd`, injects barrier VirtIO fence, emits `/dev/gpu/<ctx>/state.bin` (`R9GPUST1`).<br>2. Target `migd` replays `r9-venus` `SG_SHARED` creation ring (`R9VENUS1`: `.spv` shaders, pipelines, layouts).<br>3. **`GRES_FLAG_VENTI_SCORE` weights reload straight from `gpu02`'s local Venti/DRAM CAS** (0 migration wire bytes!); only mutable KV-cache / SSBO blobs stream over `MeshLane::BulkPage`.<br>4. Kernel installs `GpuResRemapTable` (`old_res_id -> new_res_id`) & monotonic `setfence`. | **0 weight bytes**; only mutable KV-cache + `< 64 KiB` `R9VENUS1` ring |
| **Pattern C: Graphical `r9-gpui` / `rio` App Migration** | `acme` or `chat-rs` migrating off `term01` onto `cpu02` (or back to `term01`) | App compute moves to `cpu02`'s `#G`; display scanout stays on `term01`'s `rio` | 1. Replays `r9-gpui`'s 6 embedded `.spv` Scene pipelines + glyph atlas on `cpu02`'s `#G` via Pattern B.<br>2. Keeps `/dev/wsys/<win_id>` mounted to `term01` over `9P2000.aead`.<br>3. Demotes window presentation from local `gpu_res_id` VRAM blit to `9P2000.aead` `Tstream` (`P0_CONTROL` / `BulkPage`) damage frames into `term01`'s `ExternalVenusSurface` staging blob (and promotes back to zero-copy local `gpu_res_id` blit when migrated back to `term01`!). | `< 128 KiB` Scene pipelines + live damage stream |

```text
====================================================================================================
             PHASE M.6 LOCAL `#G` VENUS COMPUTE & GPUI MIGRATION (`gpu01` -> `gpu02`)
====================================================================================================

  Source Node (`gpu01`)                                    Target Node (`gpu02`)
  ─────────────────────                                    ─────────────────────
  [User Process: r9-infer / acme / chat-rs]                [Target Container Process (Frozen)]
   • sys/src/lib/r9-venus (`SG_SHARED` ReplayRing)          • Opens /dev/gpu/clone -> target <ctx'>
     prunes destroyed Vk objects in O(1),                   • Replays `R9VENUS1` creation records
     records live .spv modules, pipelines, & blobs            (Instance, Device, .spv, Pipelines)
                        │                                                    ▲
  [Kernel: port/src/devgpu.rs (#G)]                        [Kernel: port/src/devgpu.rs (#G)]
   1. ctl: "freeze"                                         1. ctl: "setfence <next_fence_id>"
      • Gate new /cmd writes (`Ebusy` / park)               2. For each GpuResourceDesc:
      • Submit `VIRTIO_GPU_CMD_CTX_SUBMIT_3D` (nop+fence)      • Alloc host `new_res_id`
      • Sleep on `fence_rendezvous` until GPU idle!            • Insert `remap(old_res_id -> new_res_id)`
   2. state.bin (`EXT_OBINARY`, "R9GPUST1"):                   • If `GRES_FLAG_VENTI_SCORE`:
      • Emits VirtIO 1.2 feature mask, Capset 4,                 Stream immutable weights directly
        `next_fence_id`, and `GpuResourceDesc[]` ─────────►      from local Venti/DRAM CAS! (0 wire B)
   3. Mutable Blobs (`GRES_FLAG_MUTABLE_VRAM`):                • Else (`GRES_FLAG_MUTABLE_VRAM`):
      • KV-cache / SSBOs stream on `BulkPage` ────────────►      DMA into target `/dev/gpu/<ctx'>/blob`
                                                            3. If `GRES_FLAG_RIO_SURFACE` off-terminal:
                                                               • Switch `R9VenusWindow` presenter to
                                                                 `9P2000.aead` `Tstream` -> `term01` `rio`!
```

---

## 2. Kernel `#G` Extensions (`port/src/devgpu.rs` — `#![forbid(unsafe_code)]`)

To keep `port/src/devgpu.rs` minimal, zero-`unsafe`, and completely free of Vulkan wire parsing, `#G` adds one synthetic binary file (`state.bin`), four ASCII verbs on `/dev/gpu/<ctx>/ctl`, and a lightweight per-context **`GpuResRemapTable`**.

### 2.1 Synthetic File & `/dev/gpu/<ctx>/ctl` Contract

| Synthetic Node / Verb | Mode | Semantics |
|---|---|---|
| `ctl`: `tagventi <res_id> <blake3_hex64>` | `0o200` | Tags an existing immutable blob resource (`res_id`) with its verified 32-byte BLAKE3 Venti score and clears `GRES_FLAG_MUTABLE_VRAM` (`GRES_FLAG_VENTI_SCORE` asserted). Any subsequent write attempt to `/dev/gpu/<ctx>/blob` targeting a Venti-tagged `res_id` is rejected with `Eperm`—mathematically guaranteeing the VRAM contents still equal the Venti CAS block at migration time! |
| `ctl`: `bindwsys <res_id> <wsys_surface_id>` | `0o200` | Records that `res_id` backs `rio` window `<wsys_surface_id>` (`GRES_FLAG_RIO_SURFACE`), allowing `migd` and `r9-gpui` to detect local-vs-remote compositor colocation at cutover. |
| `ctl`: `freeze` / `unfreeze` | `0o200` | **`freeze`:** Transitions context to `GpuCtxState::Freezing`, blocks new `/cmd` and `/blob` mutations, emits an empty `VIRTIO_GPU_FLAG_FENCE` barrier command on `ctrl_vq` with `barrier_fence = fence_counter.fetch_add(1)`, waits on `fence_rendezvous` until VirtIO IRQ signals `last_completed_fence >= barrier_fence`, and latches `GpuCtxState::Frozen`. **`unfreeze`:** Resumes normal `/cmd` submission (used on migration abort/rollback and target cutover completion). |
| `ctl`: `setfence <u64>` | `0o200` | Valid only while `GpuCtxState::Frozen` on a freshly cloned target context. Seeds `ctx.fence_counter = max(ctx.fence_counter, next_fence_id)` so threads waking from `/dev/gpu/<ctx>/fence` or issuing monotonic userland fence IDs never observe a backward fence counter wrap! |
| `ctl`: `remap <old_res_id> <new_res_id>` | `0o200` | Valid while `GpuCtxState::Frozen`. Installs an $O(1)$ translation entry in `ctx.res_remap` (`BTreeMap<u32, u32>` / sorted 64-entry inline table) so kernel `ctl`/`blob` operations and VirtIO-GPU resource headers referencing `old_res_id` transparently address `new_res_id` on the target host VMM! |
| `/dev/gpu/<ctx>/state.bin` | `0o400` | **Requires `EXT_OBINARY` and `GpuCtxState::Frozen` (`Ebusy` if running).** Emits Phase M.2's 64-byte `GpuStateHeader` (`*b"R9GPUST1"`, `VIRTIO_GPU_CAPSET_VENUS = 4`, VirtIO 1.2 feature mask `VIRGL \| RESOURCE_BLOB \| CONTEXT_INIT`, `next_fence_id`, `replay_shm_seg_idx`) followed by `resource_count * 64B` `GpuResourceDesc` records. |

### 2.2 Safe Kernel Implementation (`port/src/devgpu.rs` Migration Module)

> **Standing Rule Reminder:** Because `port/src/devgpu.rs` resides inside `port/src/`, all additions enforce `#![no_std]` and `#![forbid(unsafe_code)]` and **require explicit owner diff review** before landing.

```rust
// port/src/devgpu.rs (Phase M.6 Migration State & Resource Remapper)
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::migration_wire::{
    GpuResourceDesc, GpuStateHeader, GRES_FLAG_3D_PIPE, GRES_FLAG_BLOB,
    GRES_FLAG_HOST_VISIBLE, GRES_FLAG_MUTABLE_VRAM, GRES_FLAG_RIO_SURFACE,
    GRES_FLAG_VENTI_SCORE, MAX_GPU_RESOURCES, VIRTIO_GPU_CAPSET_VENUS,
};

// VirtIO 1.2 §5.7.4 Feature Bits mandated by Phase 7 (#G)
pub const VIRTIO_GPU_F_VIRGL: u64         = 1 << 0;
pub const VIRTIO_GPU_F_RESOURCE_BLOB: u64 = 1 << 3;
pub const VIRTIO_GPU_F_CONTEXT_INIT: u64  = 1 << 4;
pub const R9_VENUS_REQUIRED_FEATURES: u64 =
    VIRTIO_GPU_F_VIRGL | VIRTIO_GPU_F_RESOURCE_BLOB | VIRTIO_GPU_F_CONTEXT_INIT;

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GpuCtxMigState {
    Running  = 0,
    Freezing = 1,
    Frozen   = 2,
}

#[derive(Clone, Debug)]
pub struct TrackedGpuResource {
    pub res_id: u32,
    pub blob_mem_type: u16,
    pub is_blob: bool,
    pub is_host_visible: bool,
    pub byte_size: u64,
    pub blob_id: u64,
    pub wsys_surface_id: u32,
    pub immutable_venti_score: Option<[u8; 32]>,
}

impl TrackedGpuResource {
    pub fn to_wire_desc(&self) -> GpuResourceDesc {
        let mut flags = 0u16;
        if self.is_blob {
            flags |= GRES_FLAG_BLOB;
        } else {
            flags |= GRES_FLAG_3D_PIPE;
        }
        if self.is_host_visible {
            flags |= GRES_FLAG_HOST_VISIBLE;
        }
        if self.wsys_surface_id != 0 {
            flags |= GRES_FLAG_RIO_SURFACE;
        }

        let venti_score = match self.immutable_venti_score {
            Some(score) => {
                flags |= GRES_FLAG_VENTI_SCORE;
                score
            }
            None => {
                if self.is_blob {
                    flags |= GRES_FLAG_MUTABLE_VRAM;
                }
                [0u8; 32]
            }
        };

        GpuResourceDesc {
            res_id: self.res_id,
            blob_mem_type: self.blob_mem_type,
            flags,
            byte_size: self.byte_size,
            blob_id: self.blob_id,
            wsys_surface_id: self.wsys_surface_id,
            venti_score,
        }
    }
}

/// Per-context migration tracker and `old_res_id -> new_res_id` translation table.
pub struct GpuCtxMigTracker {
    pub state: GpuCtxMigState,
    pub replay_shm_seg_idx: u16,
    pub negotiated_features: u64,
    pub next_fence_id: u64,
    pub resources: BTreeMap<u32, TrackedGpuResource>,
    /// Populated on destination node so migrated userland handles resolve to target host VirtIO IDs.
    pub old_to_new_res: BTreeMap<u32, u32>,
}

impl GpuCtxMigTracker {
    pub const fn new(negotiated_features: u64) -> Self {
        Self {
            state: GpuCtxMigState::Running,
            replay_shm_seg_idx: 0,
            negotiated_features,
            next_fence_id: 1,
            resources: BTreeMap::new(),
            old_to_new_res: BTreeMap::new(),
        }
    }

    /// Translates a user-supplied `res_id` through the post-migration remap table in O(log R)
    /// (or O(1) fast-path when `old_to_new_res` is empty on non-migrated contexts!).
    #[inline]
    pub fn resolve_res_id(&self, client_res_id: u32) -> u32 {
        if self.old_to_new_res.is_empty() {
            client_res_id
        } else {
            self.old_to_new_res
                .get(&client_res_id)
                .copied()
                .unwrap_or(client_res_id)
        }
    }

    /// Marks `res_id` immutable and backed by Venti CAS `score`. Any later `/blob` write fails `Eperm`.
    pub fn tag_resource_venti_immutable(
        &mut self,
        client_res_id: u32,
        score: [u8; 32],
    ) -> Result<()> {
        if score == [0u8; 32] {
            return Err(Error::Einval);
        }
        let actual_id = self.resolve_res_id(client_res_id);
        let res = self.resources.get_mut(&actual_id).ok_or(Error::Enoent)?;
        if !res.is_blob {
            return Err(Error::Einval);
        }
        res.immutable_venti_score = Some(score);
        Ok(())
    }

    /// Enforces write-immutability on Venti-tagged VRAM blobs so `migd` can safely skip copying them.
    #[inline]
    pub fn check_blob_writable(&self, client_res_id: u32) -> Result<u32> {
        if self.state != GpuCtxMigState::Running {
            return Err(Error::Ebusy);
        }
        let actual_id = self.resolve_res_id(client_res_id);
        let res = self.resources.get(&actual_id).ok_or(Error::Enoent)?;
        if res.immutable_venti_score.is_some() {
            return Err(Error::Eperm); // Venti-backed weight blob is strictly read-only!
        }
        Ok(actual_id)
    }

    pub fn install_remap(&mut self, old_res_id: u32, new_res_id: u32) -> Result<()> {
        if self.state != GpuCtxMigState::Frozen {
            return Err(Error::Ebusy);
        }
        if old_res_id == 0 || new_res_id == 0 {
            return Err(Error::Einval);
        }
        self.old_to_new_res.insert(old_res_id, new_res_id);
        Ok(())
    }

    pub fn seed_fence_monotonic(&mut self, incoming_next_fence: u64) -> Result<()> {
        if self.state != GpuCtxMigState::Frozen {
            return Err(Error::Ebusy);
        }
        if incoming_next_fence == 0 {
            return Err(Error::Einval);
        }
        if incoming_next_fence > self.next_fence_id {
            self.next_fence_id = incoming_next_fence;
        }
        Ok(())
    }

    /// Serializes `/dev/gpu/<ctx>/state.bin` (`EXT_OBINARY`) once `state == Frozen`.
    pub fn serialize_state_bin(&self, ctx_id: u32) -> Result<Vec<u8>> {
        if self.state != GpuCtxMigState::Frozen {
            return Err(Error::Ebusy);
        }
        if self.resources.len() > MAX_GPU_RESOURCES as usize {
            return Err(Error::E2big);
        }

        let hdr = GpuStateHeader {
            ctx_id,
            capset_id: VIRTIO_GPU_CAPSET_VENUS,
            virtio_feature_mask: self.negotiated_features,
            next_fence_id: self.next_fence_id,
            resource_count: self.resources.len() as u32,
            replay_shm_seg_idx: self.replay_shm_seg_idx,
        };

        let total_len = GpuStateHeader::LEN + self.resources.len() * GpuResourceDesc::LEN;
        let mut out = alloc::vec![0u8; total_len];
        hdr.encode(&mut out[0..GpuStateHeader::LEN])
            .map_err(|_| Error::Einval)?;

        for (i, res) in self.resources.values().enumerate() {
            let desc = res.to_wire_desc();
            let off = GpuStateHeader::LEN + i * GpuResourceDesc::LEN;
            desc.encode(&mut out[off..off + GpuResourceDesc::LEN])
                .map_err(|_| Error::Einval)?;
        }
        Ok(out)
    }
}
```

---

## 3. Userspace `r9-venus` Shadow Creation Ring (`sys/src/lib/r9-venus/src/replay.rs`)

### 3.1 Why a Compact Pruning Creation Log Beats Raw Command Recording

During steady-state execution, `r9-infer` (at 30+ tokens/sec) or `r9-gpui` (at 120 FPS) submits thousands of transient `vkCmdBindPipeline`, `vkCmdDispatch`, `vkCmdDraw`, and `vkQueueSubmit` tokens to `/dev/gpu/<ctx>/cmd`. Recording transient draw/dispatch commands would blow up memory indefinitely.

Instead, **only long-lived Vulkan state-creation calls** (`VkInstance`, `VkDevice`, SPIR-V `VkShaderModule`, `VkDescriptorSetLayout`, `VkPipelineLayout`, `VkPipeline`, `VkDeviceMemory` / blob binding, and `VkSampler`/`VkImageView`) need to exist on `gpu02`'s host Venus renderer after cutover!

`sys/src/lib/r9-venus/src/replay.rs` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) maintains a live, self-compacting **`VenusShadowLog`**:
* **Live Pruning on `vkDestroy*` / `vkFreeMemory`:** Every recorded creation packet is keyed by its 64-bit client `object_handle_id` (assigned deterministically by `r9-venus`, so client Vulkan object IDs are identical on `gpu02` after replay!). Whenever the app destroys a shader module, pipeline, or buffer, `on_destroy_object(handle_id)` removes its creation entry immediately and compacts the `SG_SHARED` `R9VENUS1` buffer before freeze.
* **Automatic Inheritance Across the Stack:** Because `r9-gpui`, `rio`, `r9-infer`, and `user/r9sl` all link `sys/src/lib/r9-venus/`, **zero application-level checkpointing code** is required in `acme`, `chat-rs`, or `r9-infer`'s forward pass!

```rust
// sys/src/lib/r9-venus/src/replay.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use port_wire_migration::{
    MigWireError, VenusCmdKind, VenusReplayHeader, VenusReplayRecordHdr, MAX_VENUS_REPLAY_BYTES,
};

#[derive(Clone, Debug)]
struct LiveCreationEntry {
    seq: u64,
    cmd_kind: VenusCmdKind,
    object_handle_id: u64,
    venus_wire_pkt: Vec<u8>, // Raw serialized Venus protocol creation packet (8B-padded on output)
}

/// Self-pruning Vulkan object-creation log stored in `r9-venus` and flushed into the context's
/// `SG_SHARED` replay segment (`R9VENUS1`) so `migd` reconstructs host Venus state on `gpu02`.
pub struct VenusShadowLog {
    next_seq: u64,
    entries: Vec<LiveCreationEntry>,
    live_payload_bytes: usize,
}

impl VenusShadowLog {
    pub const fn new() -> Self {
        Self {
            next_seq: 1,
            entries: Vec::new(),
            live_payload_bytes: 0,
        }
    }

    pub fn live_object_count(&self) -> usize {
        self.entries.len()
    }

    /// Appends a deterministic Vulkan object-creation packet (e.g. `vkCreateShaderModule` with `.spv`,
    /// `vkCreateComputePipelines`, or `AllocateAndBindBlob`).
    pub fn record_create(
        &mut self,
        cmd_kind: VenusCmdKind,
        object_handle_id: u64,
        venus_wire_pkt: &[u8],
    ) -> Result<(), MigWireError> {
        let padded_pkt_len = (venus_wire_pkt.len() + 7) & !7;
        let rec_bytes = VenusReplayRecordHdr::LEN + padded_pkt_len;
        let projected = self.live_payload_bytes.saturating_add(rec_bytes);
        if projected > MAX_VENUS_REPLAY_BYTES as usize {
            return Err(MigWireError::CountExceedsCeiling {
                count: projected as u32,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }

        // Replace any stale entry sharing the same client `object_handle_id`
        self.on_destroy_object(object_handle_id);

        let seq = self.next_seq;
        self.next_seq += 1;
        self.live_payload_bytes += rec_bytes;
        self.entries.push(LiveCreationEntry {
            seq,
            cmd_kind,
            object_handle_id,
            venus_wire_pkt: venus_wire_pkt.to_vec(),
        });
        Ok(())
    }

    /// Prunes destroyed Vulkan handles (`vkDestroyPipeline`, `vkDestroyShaderModule`, `vkFreeMemory`)
    /// in place so long-running GUI & LLM tasks never leak replay log memory.
    pub fn on_destroy_object(&mut self, object_handle_id: u64) -> bool {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.object_handle_id == object_handle_id)
        {
            let removed = self.entries.remove(pos);
            let padded_pkt_len = (removed.venus_wire_pkt.len() + 7) & !7;
            self.live_payload_bytes = self
                .live_payload_bytes
                .saturating_sub(VenusReplayRecordHdr::LEN + padded_pkt_len);
            true
        } else {
            false
        }
    }

    /// Serializes the canonical `R9VENUS1` image (`VenusReplayHeader` + 8-byte-aligned records)
    /// in creation-dependency order (`seq` ascending) into `out_shm_slice`.
    pub fn serialize_into_shm(&self, out_shm: &mut [u8]) -> Result<usize, MigWireError> {
        let total_needed = VenusReplayHeader::LEN + self.live_payload_bytes;
        if out_shm.len() < total_needed {
            return Err(MigWireError::BufferTooSmall {
                needed: total_needed,
                got: out_shm.len(),
            });
        }

        let head_seq = self.entries.first().map(|e| e.seq).unwrap_or(0);
        let tail_seq = self.entries.last().map(|e| e.seq).unwrap_or(0);

        let hdr = VenusReplayHeader {
            record_count: self.entries.len() as u32,
            payload_byte_len: self.live_payload_bytes as u32,
            head_seq,
            tail_seq,
        };
        hdr.encode(&mut out_shm[0..VenusReplayHeader::LEN])?;

        let mut cursor = VenusReplayHeader::LEN;
        for entry in &self.entries {
            let rec_hdr = VenusReplayRecordHdr {
                cmd_kind: entry.cmd_kind,
                associated_res_id: 0,
                object_handle_id: entry.object_handle_id,
                venus_pkt_len: entry.venus_wire_pkt.len() as u32,
            };
            rec_hdr.encode(&mut out_shm[cursor..cursor + VenusReplayRecordHdr::LEN])?;
            cursor += VenusReplayRecordHdr::LEN;

            let raw_len = entry.venus_wire_pkt.len();
            out_shm[cursor..cursor + raw_len].copy_from_slice(&entry.venus_wire_pkt);
            let padded_len = (raw_len + 7) & !7;
            out_shm[cursor + raw_len..cursor + padded_len].fill(0);
            cursor += padded_len;
        }

        debug_assert_eq!(cursor, total_needed);
        Ok(cursor)
    }
}
```

---

## 4. Zero-Copy Venti Weight CAS Skip for `r9-infer` (`GRES_FLAG_VENTI_SCORE`)

Consider a 2-node **`r9-infer`** deployment running LLaMA-3-8B (`16 GB` FP16 weights split across Stage 1 `Layers 0..15` = `8 GB` on `gpu01` and Stage 2 `Layers 16..31` = `8 GB` on `gpu02`, with a `128 MiB` mutable KV-cache on each stage):

1. **At Cold Ingestion (`sys/src/cmd/infer/`):**
   When `r9-infer` streams a layer tensor slab from Venti (`/n/venti` `StatelessCapV2`, `QTIMMUTABLE`) into `/dev/gpu/<ctx>/blob`, `r9-venus` invokes:
   ```text
   echo "tagventi <res_id> <blake3_score_hex64>" > /dev/gpu/<ctx>/ctl
   ```
   `devgpu.rs` locks that VRAM blob read-only (`check_blob_writable` rejects mutations with `Eperm`) and records `immutable_venti_score = Some(score)`.
2. **At Live Migration (`gpu01` $\to$ `gpu03` via `migd`):**
   * `migd` reads `/dev/gpu/<ctx>/state.bin` on `gpu01`.
   * For all `8 GB` of weight `GpuResourceDesc` entries carrying `GRES_FLAG_VENTI_SCORE`:
     **`migd` transmits `0` bytes over the `gpu01` $\to$ `gpu03` migration link!** Instead, `gpu03` resolves the 32-byte `venti_score` directly from `gpu03`'s local DRAM/NVMe Venti cache (or parallel `StatelessCapV2` `BulkPage` stripes from `venti01..03`) straight into `gpu03`'s `/dev/gpu/<ctx'>/blob`, re-tagging `tagventi` on `gpu03`.
   * Only the `128 MiB` mutable KV-cache and activation staging ring (`GRES_FLAG_MUTABLE_VRAM`) stream from `gpu01` $\to$ `gpu03` over `MeshLane::BulkPage`!
   * **Result:** Total migration payload drops by **$> 98\%$** (`8.13 GB` $\to$ `128 MiB`), while Stage 1's outbound `9P2000.aead` `Tstream` (`EXT_STREAM_PRIO = P0_CONTROL`) activation channel to Stage 2 (`gpu02`) swaps cleanly via Phase M.4 `Treclaim(LIVE_SWAP)` between two tokens!

---

## 5. `r9-gpui` & `rio` Seamless Local $\leftrightarrow$ Remote `ExternalVenusSurface` Transition

In **Phase GPUI.1 & GPUI.2**, an `r9-gpui` application (`acme`, `chat-rs`) running locally on `term01` renders its `gpui::Scene` (using the 6 offline SPIR-V shaders: `shadow.spv`, `quad.spv`, `path.spv`, `underline.spv`, `mono_sprite.spv`, `poly_sprite.spv`) into a `#G` scanout texture (`gpu_res_id`) and notifies `rio` via `/dev/wsys/<win_id>/wctl` (`present <gpu_res_id> <w> <h>`), allowing `rio` on `term01` to composite the window via a zero-copy host VRAM `PolychromeSprite` / `ExternalVenusSurface` blit (`< 0.2 ms`).

What happens when `migctl move <acme_pid> --to <cpu02_hex>` moves `acme` off `term01` onto compute node `cpu02` (for heavy workspace indexing/builds) while the user stays seated at `term01`?

### Dual-Mode `SurfacePresentMode` in `sys/src/lib/r9-gpui/src/present.rs`

1. **Colocation Detection Without App Involvement:**
   * `rio` on `term01` exposes `term01`'s 16-byte `NodeId` in `/dev/wsys/<win_id>/wctl` (`host_node=<term01_hex>`).
   * After `migd` thaws `acme` on `cpu02` (`local_node=<cpu02_hex>`), `R9VenusWindow::draw(&self, scene: &gpui::Scene)` compares `wsys_host_node` against `/dev/sysnode` (`cpu02_hex`) on the very next frame!
2. **Automatic Demotion (`LocalZeroCopyVram` $\to$ `RemoteAeadDamageStream`):**
   * Detecting `wsys_host_node != local_node`, `R9VenusWindow` renders `gpui::Scene` using `cpu02`'s local `#G` (already reconstructed via `R9VENUS1` replay!) into a `HOST_VISIBLE` readback blob, diffs dirty damage tiles (`64x64` tile BLAKE3/CRC64 dirty mask), and streams only changed damage rectangles over `/dev/wsys/<win_id>/surface_stream` (`9P2000.aead` `Tstream` back to `term01`).
   * On `term01`, `rio` uploads incoming `surface_stream` damage tiles directly into its retained `ExternalVenusSurface` staging blob for `<win_id>`—keeping `acme`'s window chrome, 3-button mouse chording (`/dev/wsys/<win_id>/mouse`), keyboard input (`cons`), and `/dev/snarf` clipboard **100% live and interactive**!
3. **Automatic Re-Promotion (`RemoteAeadDamageStream` $\to$ `LocalZeroCopyVram`):**
   * If `migctl move <acme_pid> --to <term01_hex>` later migrates `acme` back onto `term01`, `wsys_host_node == local_node` becomes `true` again; `R9VenusWindow` issues `bindwsys <new_res_id> <win_id>` and immediately resumes `< 0.2 ms` zero-copy host VRAM `ExternalVenusSurface` blitting!

```rust
// sys/src/lib/r9-gpui/src/present.rs (#![forbid(unsafe_code)])

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SurfacePresentMode {
    /// App and `rio` share the same physical node (`local_node == wsys_host_node`):
    /// zero-copy `#G` host-to-host VRAM `ExternalVenusSurface` blit (< 0.2 ms).
    LocalZeroCopyVram { exported_gpu_res_id: u32 },
    /// App migrated to remote compute node (`local_node != wsys_host_node`):
    /// streams dirty damage rectangles over `9P2000.aead` `Tstream` into `rio`'s staging blob.
    RemoteAeadDamageStream { epoch: u32 },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DamageRectHeader {
    pub magic: [u8; 4],    // *b"R9DM" (damage frame tile)
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub stride_bytes: u32, // RGBA8 row stride (`width * 4`)
}

impl DamageRectHeader {
    pub const LEN: usize = 16;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..4].copy_from_slice(&self.magic);
        out[4..6].copy_from_slice(&self.x.to_le_bytes());
        out[6..8].copy_from_slice(&self.y.to_le_bytes());
        out[8..10].copy_from_slice(&self.width.to_le_bytes());
        out[10..12].copy_from_slice(&self.height.to_le_bytes());
        out[12..16].copy_from_slice(&self.stride_bytes.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < Self::LEN || &buf[0..4] != b"R9DM" {
            return None;
        }
        Some(Self {
            magic: *b"R9DM",
            x: u16::from_le_bytes([buf[4], buf[5]]),
            y: u16::from_le_bytes([buf[6], buf[7]]),
            width: u16::from_le_bytes([buf[8], buf[9]]),
            height: u16::from_le_bytes([buf[10], buf[11]]),
            stride_bytes: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        })
    }
}

/// Pure decision function determining presentation mode after boot or live migration thaw.
#[inline]
pub fn select_present_mode(
    local_node_id: &[u8; 16],
    wsys_host_node_id: &[u8; 16],
    local_scanout_res_id: u32,
    mig_epoch: u32,
) -> SurfacePresentMode {
    if local_node_id == wsys_host_node_id {
        SurfacePresentMode::LocalZeroCopyVram {
            exported_gpu_res_id: local_scanout_res_id,
        }
    } else {
        SurfacePresentMode::RemoteAeadDamageStream { epoch: mig_epoch }
    }
}
```

---

## 6. Target Cutover Integration in `migd` (`sys/src/cmd/migd/src/{source.rs,target.rs}`)

Phase M.6 plugs into Phase M.5's 5-phase `migd` state machine with clean fail-safe rollback (`GpuFreezeRollbackGuard`):

1. **Mesh Target Filtering (`discovery.rs` & `migctl`):**
   If `/proc/<pid>/snap` contains any open local `#G` context (`SnapFdPayload::LocalSynthetic { dev_letter: b'G', .. }`), `migctl` / `migd` automatically requires `venus=1` in the destination node's `MeshBeaconV1` attribute string (`beacon -r cpu:mig -t "arch=...,venus=1"`), refusing targets without VirtIO-GPU Venus Capset 4 before pre-copy even starts!
2. **Phase 3 Freeze Ordering (`source.rs`):**
   * Before freezing CPU threads (`trackdirty freeze`), `migd` writes `"freeze"` to `/dev/gpu/<ctx>/ctl` (draining active VirtIO-GPU `ctrl_vq` fences on `gpu01`), then freezes `RFMEM` CPU threads so `r9-venus`'s `SG_SHARED` `R9VENUS1` replay buffer and `state.bin` are 100% consistent.
   * Reads `/dev/gpu/<ctx>/state.bin` (`R9GPUST1`) onto `MeshLane::Metadata` and streams only `GRES_FLAG_MUTABLE_VRAM` blobs onto `MeshLane::BulkPage`.
3. **Phase 4 Replay & Remap (`target.rs` on `gpu02`):**
   * Clones `/dev/gpu/clone` $\to$ `<new_ctx>` inside the frozen target container process.
   * Allocates target blobs (`GRES_FLAG_VENTI_SCORE` blobs ingested directly from local Venti/DRAM CAS; `GRES_FLAG_MUTABLE_VRAM` blobs populated from `MeshLane::BulkPage`), writes `"remap <old_res_id> <new_res_id>"` and `"setfence <next_fence_id>"` to `/dev/gpu/<new_ctx>/ctl`, and replays the `R9VENUS1` creation packets from the staged `SG_SHARED` segment into `/dev/gpu/<new_ctx>/cmd` + barrier fence wait.
   * Writes `"unfreeze"` on `/dev/gpu/<new_ctx>/ctl` immediately prior to `trackdirty thaw`!
   * *(On any replay error or host VirtIO-GPU OOM on `gpu02`: `target.rs` closes `<new_ctx>`, scrubs `aead_pager`, and returns `Rerror`; `source.rs`'s `GpuFreezeRollbackGuard` writes `"unfreeze"` on `gpu01` and thaws the source process cleanly!)*

---

## 7. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.6a (`RED` — Host Unit Pins for `GpuCtxMigTracker`, `VenusShadowLog` & `SurfacePresentMode`):**
   * Write unit tests in `port/src/devgpu.rs`, `sys/src/lib/r9-venus/src/replay.rs`, and `sys/src/lib/r9-gpui/src/present.rs` covering `tagventi` write-immutability (`Eperm`), monotonic `setfence`, `old_to_new_res` remapping, `VenusShadowLog` object destruction pruning, and `LocalZeroCopyVram` $\leftrightarrow$ `RemoteAeadDamageStream` colocation transitions.
   * Confirm `cargo xtask test` fails (`RED`) against stubbed methods.
2. **Step M.6b (`GREEN` — Kernel `#G` Migration Extensions & Owner Diff Review Pause):**
   * Implement `GpuCtxMigTracker`, `/dev/gpu/<ctx>/state.bin`, and `ctl` (`freeze`, `unfreeze`, `setfence`, `remap`, `tagventi`, `bindwsys`) in `port/src/devgpu.rs`.
   * **Pause for mandatory owner diff review on `port/src/devgpu.rs`!**
   * Confirm `UNSAFE-AUDIT.md` requires **zero edits** (`port/src/devgpu.rs` and `sys/src/lib/r9-venus/` are 100% `#![forbid(unsafe_code)]`).
3. **Step M.6c (`GREEN` — Wire `r9-venus`, `r9-gpui` / `rio`, `r9-infer`, and `migd`):**
   * Hook `VenusShadowLog` into `sys/src/lib/r9-venus/`'s creation/destruction wrappers, add `tagventi` on Venti weight load in `sys/src/cmd/infer/`, add `surface_stream` damage ingestion in `sys/src/cmd/rio/`, and wire `#G` freeze/replay into `sys/src/cmd/migd/`.
4. **Step M.6d (`2x GREEN` — Symmetric `x86_64` & `aarch64` Multi-Node `#G` QEMU Gates):**
   * Run `cargo xtask test-mig --suite gpu --arch x86-64` and `--arch aarch64` twice consecutively (`2x GREEN`) using headless VirtIO-GPU Venus (`-device virtio-gpu-gl-pci,hostmem=256M,blob=true,venus=true -display egl-headless`).

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M6-G1** | `cargo xtask check` | Zero `unsafe` in `port/src/devgpu.rs`, `sys/src/lib/r9-venus/`, `sys/src/lib/r9-gpui/`, `sys/src/cmd/rio/`, `sys/src/cmd/infer/`, and `sys/src/cmd/migd/`; `clippy -D warnings` clean; `UNSAFE-AUDIT.md` 1:1 lockstep. | Host + `x86_64` & `aarch64` builds |
| **M6-G2** | `cargo xtask test` | 1. `devgpu_tagventi_locks_blob_readonly_and_emits_venti_score_flag`<br>2. `devgpu_state_bin_requires_frozen_and_ext_obinary`<br>3. `devgpu_setfence_enforces_strict_monotonic_counter`<br>4. `devgpu_res_remap_translates_migrated_client_ids_transparently`<br>5. `venus_shadow_log_prunes_destroyed_pipelines_and_preserves_seq_order`<br>6. `gpui_present_mode_demotes_off_node_and_repromotes_on_return` | Host unit suite (`2x GREEN`) |
| **M6-G3** | `cargo xtask test-mig --suite gpu --arch x86-64`<br>`cargo xtask test-mig --suite gpu --arch aarch64` | Boots QEMU cluster (`venti01`, `gpu01`, `gpu02`, `term01`, `-smp 2`, VirtIO-GPU Venus enabled, orchestrated via Phase M.1 `r9-cc`) and verifies all 3 `#G` mobility patterns:<br>1. **Pattern A (Stationary Remote `#G`):** `r9-infer` orchestrator on `gpu01` holding `/n/gpu02/dev/gpu/0/*` live-migrates to a CPU worker; `Treclaim(LIVE_SWAP)` swaps `#G` handles in 1 RTT with **0 GPU resets** on `gpu02`.<br>2. **Pattern B (`r9-infer` Local `#G` Compute + Venti CAS Weight Skip):** Stage 1 running SPIR-V `gemm.spv` + `rms_norm.spv` over a 32 MiB Venti-backed weight blob (`tagventi`) and a 4 MiB mutable KV-cache SSBO live-migrates from `gpu01` $\to$ `gpu02` mid-generation. Byte counters confirm **0 bytes of the 32 MiB weight blob cross `gpu01` $\to$ `gpu02`**, `R9VENUS1` replays `.spv` pipelines cleanly, `fence_counter` increases monotonically, and sampled output tokens match the unmigrated CPU/GPU reference **bit-for-bit**!<br>3. **Pattern C (`r9-gpui` + `rio` Round-Trip Display Mobility):** Launches a live `r9-gpui` app window inside `term01`'s `rio` (`LocalZeroCopyVram`), live-migrates it to `gpu01` (verifies automatic transition to `RemoteAeadDamageStream` with live mouse/keyboard response on `term01`), then live-migrates it back to `term01` (verifies automatic re-promotion to `LocalZeroCopyVram` zero-copy `gpu_res_id` blitting!). | Must pass `2x GREEN` on **both** `x86_64` (`q35`) and `aarch64` (`virt`) |

---

## 8. Files Touched Summary

* `port/src/devgpu.rs` *(Add `GpuCtxMigTracker`, `state.bin` `EXT_OBINARY` endpoint, and `ctl` verbs `freeze`, `unfreeze`, `setfence`, `remap`, `tagventi`, `bindwsys` — `#![no_std]`, `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `sys/src/lib/r9-venus/src/{replay.rs,lib.rs}` *(New/Updated — self-pruning `VenusShadowLog` `R9VENUS1` `SG_SHARED` serializer — `#![no_std]`, `#![forbid(unsafe_code)]`)*
* `sys/src/lib/r9-gpui/src/present.rs` & `sys/src/cmd/rio/src/wsys.rs` *(Add `SurfacePresentMode` colocation detector and `/dev/wsys/<win_id>/surface_stream` `Tstream` damage ingestion — `#![forbid(unsafe_code)]`)*
* `sys/src/cmd/infer/src/vk/mod.rs` *(Invoke `tagventi <res_id> <score>` when staging `QTIMMUTABLE` Venti tensor blocks into `#G` — `#![forbid(unsafe_code)]`)*
* `sys/src/cmd/migd/src/{source.rs,target.rs,discovery.rs}` *(Add `venus=1` beacon check, `GpuFreezeRollbackGuard`, `R9VENUS1` replay, and `GRES_FLAG_VENTI_SCORE` Venti CAS reload)*
* `xtask/src/test_mig.rs` & `flake.nix` *(Add `--suite gpu` multi-node VirtIO-GPU Venus gate + `.#gate-gpu-mig-x64` and `.#gate-gpu-mig-arm64`)*