# Phase M.2: Safe `EXT_OBINARY` Migration Wire Codecs (`port/src/migration_wire.rs`)

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.2 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN`)
* **Depends On:** `port/src/wire_aead_v2.rs` (`StatefulHandle`, `StatelessCapV2`, `Opcode::Treclaim`/`Rreclaim`), `port/src/wire_tlv_v2.rs` (`EXT_OBINARY`, `EXT_QID_VOLATILITY`, `VolatilityClass`), `ds/` (`RoaringBitmap` container framing)
* **Unlocks:**
  * **Phase M.3:** `#p` (`/proc/<pid>/dirty` & `/proc/<pid>/snap`)
  * **Phase M.4:** `Treclaim(LIVE_SWAP)` (`port/src/reclaim_batch.rs`)
  * **Phase M.5:** `migd` / `migctl` userspace codec sharing
  * **Phase M.6:** `#G` (`/dev/gpu/<ctx>/state.bin` & `r9-venus` `R9VR` shadow replay ring)
  * **Phase M.7:** `#V` (`/dev/vm/<id>/dirty` & `/dev/vm/<id>/regs` `VmStateHeader`)
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, `#![no_std]` + `#![forbid(unsafe_code)]` in `port/`, zero raw pointer casts, explicit zero-reserved padding verification, symmetric `x86_64` + `aarch64` endianness and layout parity, **owner diff review required on `port/src/migration_wire.rs`**)

---

## 1. Architectural Purpose & Alignment Summary

In ADR-008 v1, binary wire contracts mixed `Tcompound(OP_BATCH_RECLAIM)` headers, `draw(3)` `draw_img_id` fields, and `Qid.qtype` volatility bits. Under **ADR-008 (Rev 2)** and **RFC 9200 (`9P2000.aead`)**, every synthetic control file read/written with `EXT_OBINARY` (`0x0010`) and every `Treclaim` (`136`) / `Rreclaim` (`137`) live-swap payload shares a single, self-contained, zero-`unsafe` codec module: **`port/src/migration_wire.rs`**.

### Key Rev 2 Wire Reconciliations Encoded in M.2
1. **Byte-Exact Fixed Layouts with Zero Alignment Traps:** Rather than relying on `#[repr(C)]` over native `u16`/`u32`/`u64` fields (which can silently introduce compiler padding or tempt `unsafe` slice transmutes), every wire structure encodes and decodes strictly to/from fixed `[u8; 64]`, `[u8; 32]`, `[u8; 24]`, or `[u8; 16]` buffers using bounds-checked `from_le_bytes` / `to_le_bytes` helpers and compile-time `const` size assertions.
2. **Canonical Zero-Padding Enforcement:** All reserved bytes in every header and record **MUST** be zero on encode and **MUST** be verified zero on decode (`MigWireError::NonZeroReserved`). Because `9P2000.aead` authenticates payloads under Keyed BLAKE3 (`"r9 pkt mac"`) and `Treclaim(LIVE_SWAP)` authenticates `handoff_proof` over canonical batch metadata, rejecting non-zero reserved bytes prevents covert channel leakage and non-canonical MAC malleability.
3. **`Treclaim(LIVE_SWAP)` Replaces `Tcompound(OP_BATCH_RECLAIM)`:** `TreclaimBatchHdr` (`*b"R9TRCLM1"`, 64B) and `RreclaimBatchHdr` (`*b"R9RRCLM1"`, 64B) travel inside `Opcode::Treclaim (136)` / `Opcode::Rreclaim (137)` on `MeshLane::Control`, binding 16-byte `src_node_id` / `dst_node_id` (`NodeId`) and a 32-byte Keyed BLAKE3 `handoff_proof`, while keeping `Tcompound` strictly single-mutation per RFC 9200 §6.3.1.
4. **Unified `DirtyMapHeader` Across `#p` and `#V`:** Both `/proc/<pid>/dirty` (virtual page index `vaddr >> 12`) and `/dev/vm/<id>/dirty` (guest physical frame index `gpa >> 12`) share the exact same 64-byte `DirtyMapHeader` + `DirtySegmentDesc` + `RoaringContainerHdr` framing (`DirtyDomain::ProcessMm = 1`, `DirtyDomain::VmGuestPhys = 2`), halving parser surface area in `migd`.
5. **Venti CAS Deduplication (`backing_score: [u8; 32]`):** Both `DirtySegmentDesc` (for `QTIMMUTABLE` Demand-Paged executable/rodata segments) and `GpuResourceDesc` / `VenusReplayRecord` (`R9_BLOB_VENTI_SCORE`) carry an optional 32-byte BLAKE3 Venti score so `migd` skips transmitting multi-gigabyte immutable binaries and `r9-infer` LLM weights over `MeshLane::BulkPage`.
6. **GPUI `ExternalVenusSurface` Rebinding:** Replaces legacy `draw_img_id` with `wsys_surface_id: u32` + `GRES_FLAG_RIO_SURFACE` for seamless `rio` GPUI compositor re-attachment across nodes.

---

## 2. Complete Wire Structure Registry

| Structure | Synthetic File / Wire Carrier | Exact Wire Size | Magic (`[u8; 8]` / `[u8; 4]`) | Primary Invariants Enforced on Decode |
|---|---|---|---|---|
| `DirtyMapHeader` | `/proc/<pid>/dirty` & `/dev/vm/<id>/dirty` | `64 B` | `*b"R9DIRTY1"` | `arch_id` $\in \{1, 2\}$ (`x86_64`, `aarch64`); `domain` $\in \{1, 2\}$; `segment_count <= 256`; `roaring_byte_len <= 8 MiB` & 8B-aligned |
| `DirtySegmentDesc` | `/proc/<pid>/dirty` & `/dev/vm/<id>/dirty` | `64 B` | *(record)* | `base_page` / `page_count` non-overlapping; `volatility` $\in \{0x20, 0x40, 0x80\}$; `SEG_FLAG_VENTI_BACKED` requires non-zero `backing_score` |
| `RoaringContainerHdr` | `/proc/<pid>/dirty` & `/dev/vm/<id>/dirty` | `16 B` | *(record)* | Covers $65{,}536 \times 4\text{ KiB} = 256\text{ MiB}$; `kind` $\in \{\text{Array}=1, \text{Bitmap}=2, \text{Run}=3\}$; `cardinality_minus_one` & `payload_byte_len` match container kind |
| `ProcSnapHeader` | `/proc/<pid>/snap` | `64 B` | `*b"R9PSNAP1"` | Rejects `PROC_SEC_PRIVATE \| PROC_SEC_NOSWAP` (`factotum` non-migratable); validates thread/FD/ns record counts |
| `SnapFdRecord` | `/proc/<pid>/snap` (`Fgrp` table) | `64 B` | *(record)* | Discriminates `FD_KIND_STATEFUL` (`StatefulHandle`, `gen != 0`), `FD_KIND_STATELESS` (`36B StatelessCapV2`), and `FD_KIND_LOCAL_DEV` |
| `GpuStateHeader` | `/dev/gpu/<ctx>/state.bin` (`#G`) | `64 B` | `*b"R9GPUST1"` | Requires VirtIO-GPU `CAPSET_VENUS (4)`; `next_fence_id > 0`; `resource_count <= 4096` |
| `GpuResourceDesc` | `/dev/gpu/<ctx>/state.bin` (`#G`) | `64 B` | *(record)* | `res_id != 0`; `byte_size` 4 KB-aligned for blobs; optional 32B Venti `backing_score` (`GRES_FLAG_VENTI_SCORE`) & `wsys_surface_id` |
| `VenusReplayHeader` | `sys/src/lib/r9-venus` `SG_SHARED` ring | `64 B` | `*b"R9VENUS1"` | Validates shadow creation ring bounds (`record_count`, `payload_byte_len <= 16 MiB`, `head_seq <= tail_seq`) |
| `VenusReplayRecordHdr` | `sys/src/lib/r9-venus` `SG_SHARED` ring | `16 B` | *(record)* | `vk_cmd_type` $\in 1..=9$; 8-byte padded record framing for idempotent Vulkan object replay |
| `VmStateHeader` | `/dev/vm/<id>/regs` (`#V` `r9SL`) | `64 B` | `*b"R9VMSNP1"` | `arch_id` $\in \{1, 2\}$; `vcpu_count` $\in 1..=64$; `irqchip_kind` matches arch (`LAPIC/IOAPIC` vs `VGICv3`) |
| `TreclaimBatchHdr` | `Treclaim (136)` on `MeshLane::Control` | `96 B` (`64B + 32B`) | `*b"R9TRCLM1"` | `flags & RECLAIM_FLAG_LIVE_SWAP != 0`; `src_node_id != dst_node_id`; `entry_count` $\in 1..=1024$; 32B `handoff_proof` |
| `ReclaimSwapEntry` | `Treclaim (136)` on `MeshLane::Control` | `24 B` | *(record)* | `old_handle` valid `StatefulHandle` (`gen != 0`); `volatility` $\in \{0x40, 0x80\}$ (`Immutable` uses zero-RPC `StatelessCapV2`!) |
| `RreclaimBatchHdr` | `Rreclaim (137)` on `MeshLane::Control` | `64 B` | `*b"R9RRCLM1"` | `status` (`0 = COMMITTED`, `1 = ABORTED_VALIDATION`, `2 = ABORTED_CRL_REVOKED`, `3 = ABORTED_LEASE_CONFLICT`); `committed_count` |
| `ReclaimSwapResult` | `Rreclaim (137)` on `MeshLane::Control` | `24 B` | *(record)* | Echoes `fgrp_fd`, active `StatefulHandle`, preserved `lease_generation` (0 bump!), and `granted_mode` |

---

## 3. Binary Stream Framing Diagrams

### 3.1 `/proc/<pid>/dirty` and `/dev/vm/<id>/dirty` (`EXT_OBINARY` Stream)
```text
+-----------------------------------------------------------------------+ 0
| DirtyMapHeader (64 B, Magic = "R9DIRTY1")                             |
|  • arch_id (x86_64=1, aarch64=2), domain (ProcMm=1, VmGpa=2), flags   |
|  • generation, dirty_page_count, segment_count (S), container_count(C)|
+-----------------------------------------------------------------------+ 64
| DirtySegmentDesc[0 .. S] (S * 64 B)                                   |
|  • base_page, page_count, prot_flags, volatility_class                |
|  • backing_score[32] (BLAKE3 Venti CAS score if SEG_FLAG_VENTI_BACKED)|
+-----------------------------------------------------------------------+ 64 + S*64
| RoaringContainer[0 .. C] (8-Byte Aligned Stream = roaring_byte_len)   |
|  ┌─────────────────────────────────────────────────────────────────┐  |
|  │ RoaringContainerHdr (16 B): high_key (256 MiB chunk), kind, len │  |
|  ├─────────────────────────────────────────────────────────────────┤  |
|  │ Payload: Array (2B * N) | Bitmap (8192 B) | Run (4B * N_runs)   │  |
|  │ Zero-padded to 8-byte boundary                                  │  |
|  └─────────────────────────────────────────────────────────────────┘  |
+-----------------------------------------------------------------------+
```

### 3.2 `Treclaim (136)` / `Rreclaim (137)` `LIVE_SWAP` Batch Cutover (`MeshLane::Control`)
```text
Treclaim Request Body (Plaintext inside 9P2000.aead Control Lane Frame):
+-----------------------------------------------------------------------+ 0
| TreclaimBatchHdr (96 B, Magic = "R9TRCLM1")                           |
|  • flags (RECLAIM_FLAG_LIVE_SWAP | RECLAIM_FLAG_ATOMIC_2PL)           |
|  • entry_count (N <= 1024), batch_nonce (u64)                         |
|  • src_node_id[16], dst_node_id[16]                                   |
|  • handoff_proof[32] = Keyed_BLAKE3(cap_tok, "r9 live fid swap", ...) |
+-----------------------------------------------------------------------+ 96
| ReclaimSwapEntry[0 .. N] (N * 24 B)                                   |
|  • fgrp_fd (u32), volatility (u8), req_lease_mode (u8), pad (2B = 0)  |
|  • handle: StatefulHandle (8 B, gen != 0)                             |
|  • expected_lease_gen: u64 (8 B)                                      |
+-----------------------------------------------------------------------+ 96 + N*24
```

---

## 4. Complete `#![forbid(unsafe_code)]` Implementation (`port/src/migration_wire.rs`)

> **Standing Rule Reminder:** Because `port/src/migration_wire.rs` resides inside `port/src/`, this module enforces `#![no_std]` and `#![forbid(unsafe_code)]` and **requires explicit owner diff review** before landing. It is designed with zero I/O or allocator coupling in its core struct codecs so `sys/src/cmd/migd/` and `sys/src/lib/r9-venus/` can share or vendor the exact wire definitions cleanly.

```rust
// port/src/migration_wire.rs
#![no_std]
#![forbid(unsafe_code)]

use crate::wire_aead_v2::{StatefulHandle, StatelessCapV2, WireError, STATELESS_CAP_V2_LEN};
use crate::wire_tlv_v2::VolatilityClass;

// ============================================================================
// Magic Constants & Protocol Ceilings
// ============================================================================

pub const R9_DIRTY_MAGIC: [u8; 8]    = *b"R9DIRTY1";
pub const R9_PSNAP_MAGIC: [u8; 8]    = *b"R9PSNAP1";
pub const R9_GPUST_MAGIC: [u8; 8]    = *b"R9GPUST1";
pub const R9_VENUS_MAGIC: [u8; 8]    = *b"R9VENUS1";
pub const R9_VMSNP_MAGIC: [u8; 8]    = *b"R9VMSNP1";
pub const R9_TRECLAIM_MAGIC: [u8; 8] = *b"R9TRCLM1";
pub const R9_RRECLAIM_MAGIC: [u8; 8] = *b"R9RRCLM1";

pub const MIG_WIRE_VERSION: u16 = 1;

/// Symmetric architecture identifiers (riscv64 intentionally excluded per Rev 2 parity freeze).
#[repr(u16)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigArch {
    X86_64  = 1,
    Aarch64 = 2,
}

impl MigArch {
    pub const fn from_u16(v: u16) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::X86_64),
            2 => Ok(Self::Aarch64),
            _ => Err(MigWireError::UnsupportedArch(v)),
        }
    }
}

/// Distinguishes `#p` (`/proc/<pid>/dirty`) from `#V` (`/dev/vm/<id>/dirty`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DirtyDomain {
    ProcessMm   = 1,
    VmGuestPhys = 2,
}

impl DirtyDomain {
    pub const fn from_u8(v: u8) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::ProcessMm),
            2 => Ok(Self::VmGuestPhys),
            _ => Err(MigWireError::InvalidDomain(v)),
        }
    }
}

pub const MAX_DIRTY_SEGMENTS: u16      = 256;
pub const MAX_ROARING_STREAM_BYTES: u32 = 8 * 1024 * 1024; // 8 MiB ceiling
pub const MAX_SNAP_THREADS: u16        = 256;
pub const MAX_SNAP_FDS: u16            = 4096;
pub const MAX_SNAP_NS_MOUNTS: u16      = 512;
pub const MAX_GPU_RESOURCES: u32       = 4096;
pub const MAX_VENUS_REPLAY_BYTES: u32  = 16 * 1024 * 1024; // 16 MiB ceiling
pub const MAX_VM_VCPUS: u16            = 64;
pub const MAX_RECLAIM_BATCH: u16       = 1024;

// Process security & migration flags (`proc_sec_flags`)
pub const PROC_SEC_RFNOLEGACY: u32 = 1 << 0;
pub const PROC_SEC_RFCKEY: u32     = 1 << 1;
pub const PROC_SEC_NOSWAP: u32     = 1 << 2;
pub const PROC_SEC_PRIVATE: u32    = 1 << 3;
pub const PROC_SEC_KNOWN_MASK: u32 = 0x0000_000F;

// DirtyMapHeader flags
pub const DIRTY_FLAG_FROZEN_FINAL: u16    = 1 << 0;
pub const DIRTY_FLAG_CLEARED_ON_READ: u16 = 1 << 1;
pub const DIRTY_FLAG_HAS_SHARED_SEG: u16  = 1 << 2;
pub const DIRTY_FLAG_KNOWN_MASK: u16      = 0x0007;

// DirtySegmentDesc flags
pub const SEG_FLAG_READ: u16         = 1 << 0;
pub const SEG_FLAG_WRITE: u16        = 1 << 1;
pub const SEG_FLAG_EXEC: u16         = 1 << 2;
pub const SEG_FLAG_SHARED: u16       = 1 << 3; // segattach(SG_SHARED)
pub const SEG_FLAG_VENTI_BACKED: u16 = 1 << 4; // Immutable Venti CAS score present; zero wire pages!
pub const SEG_FLAG_KNOWN_MASK: u16   = 0x001F;

// GpuResourceDesc flags
pub const GRES_FLAG_BLOB: u16         = 1 << 0;
pub const GRES_FLAG_3D_PIPE: u16      = 1 << 1;
pub const GRES_FLAG_HOST_VISIBLE: u16 = 1 << 2;
pub const GRES_FLAG_VENTI_SCORE: u16  = 1 << 3; // R9_BLOB_VENTI_SCORE: reload weights from Venti!
pub const GRES_FLAG_RIO_SURFACE: u16  = 1 << 4; // ExternalVenusSurface bound to rio window
pub const GRES_FLAG_MUTABLE_VRAM: u16 = 1 << 5; // Needs BulkPage transfer (e.g. KV-cache / SSBO)
pub const GRES_FLAG_KNOWN_MASK: u16   = 0x003F;

pub const VIRTIO_GPU_CAPSET_VENUS: u32 = 4;

// TreclaimBatchHdr flags & RreclaimBatchHdr status codes
pub const RECLAIM_FLAG_LIVE_SWAP: u16  = 1 << 0;
pub const RECLAIM_FLAG_ATOMIC_2PL: u16 = 1 << 1;
pub const RECLAIM_FLAG_KNOWN_MASK: u16 = 0x0003;

pub const RECLAIM_STATUS_COMMITTED: u16          = 0;
pub const RECLAIM_STATUS_ABORTED_VALIDATION: u16 = 1;
pub const RECLAIM_STATUS_ABORTED_CRL: u16        = 2;
pub const RECLAIM_STATUS_ABORTED_CONFLICT: u16   = 3;

// ============================================================================
// Unified Error Type
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MigWireError {
    BufferTooSmall { needed: usize, got: usize },
    BadMagic,
    UnsupportedVersion(u16),
    UnsupportedArch(u16),
    InvalidDomain(u8),
    UnknownFlags(u32),
    NonZeroReserved,
    UnalignedLength(u32),
    CountExceedsCeiling { count: u32, max: u32 },
    NonMigratablePrivateProcess,
    MissingVentiScore,
    UnexpectedVentiScore,
    InvalidRoaringContainer,
    InvalidFdRecordKind(u8),
    InvalidVenusCapset(u32),
    InvalidFenceCounter,
    InvalidVenusCmdType(u16),
    InvalidVcpuCount(u16),
    SameSourceAndTargetNode,
    EmptyReclaimBatch,
    ImmutableHandleInLiveSwap,
    Wire(WireError),
}

impl From<WireError> for MigWireError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

// ============================================================================
// Safe Little-Endian & Zero-Padding Helpers
// ============================================================================

#[inline]
const fn align_up_8_u32(n: u32) -> Option<u32> {
    match n.checked_add(7) {
        Some(v) => Some(v & !7),
        None => None,
    }
}

#[inline]
fn check_all_zero(slice: &[u8]) -> Result<(), MigWireError> {
    for &b in slice {
        if b != 0 {
            return Err(MigWireError::NonZeroReserved);
        }
    }
    Ok(())
}

#[inline]
fn is_all_zero_32(arr: &[u8; 32]) -> bool {
    let mut acc = 0u8;
    let mut i = 0;
    while i < 32 {
        acc |= arr[i];
        i += 1;
    }
    acc == 0
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

// ============================================================================
// 1. Dirty Tracking Stream (`/proc/<pid>/dirty` & `/dev/vm/<id>/dirty`)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtyMapHeader {
    pub arch: MigArch,
    pub domain: DirtyDomain,
    pub flags: u16,
    pub generation: u32,
    pub dirty_page_count: u64,
    pub roaring_byte_len: u32,
    pub proc_sec_flags: u32,
    pub mm_epoch: u64,
    pub segment_count: u16,
    pub container_count: u16,
}

impl DirtyMapHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_DIRTY_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12] = self.domain as u8;
        out[13] = 0; // reserved
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        out[16..20].copy_from_slice(&self.generation.to_le_bytes());
        out[20..24].copy_from_slice(&self.roaring_byte_len.to_le_bytes());
        out[24..32].copy_from_slice(&self.dirty_page_count.to_le_bytes());
        out[32..36].copy_from_slice(&self.proc_sec_flags.to_le_bytes());
        out[36..38].copy_from_slice(&self.segment_count.to_le_bytes());
        out[38..40].copy_from_slice(&self.container_count.to_le_bytes());
        out[40..48].copy_from_slice(&self.mm_epoch.to_le_bytes());
        // out[48..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_DIRTY_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        if buf[13] != 0 {
            return Err(MigWireError::NonZeroReserved);
        }
        check_all_zero(&buf[48..64])?;

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            domain: DirtyDomain::from_u8(buf[12])?,
            flags: read_u16_le(buf, 14),
            generation: read_u32_le(buf, 16),
            roaring_byte_len: read_u32_le(buf, 20),
            dirty_page_count: read_u64_le(buf, 24),
            proc_sec_flags: read_u32_le(buf, 32),
            segment_count: read_u16_le(buf, 36),
            container_count: read_u16_le(buf, 38),
            mm_epoch: read_u64_le(buf, 40),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !DIRTY_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if (self.proc_sec_flags & !PROC_SEC_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.proc_sec_flags));
        }
        if (self.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(MigWireError::NonMigratablePrivateProcess);
        }
        if self.segment_count > MAX_DIRTY_SEGMENTS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.segment_count as u32,
                max: MAX_DIRTY_SEGMENTS as u32,
            });
        }
        if (self.roaring_byte_len & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.roaring_byte_len));
        }
        if self.roaring_byte_len > MAX_ROARING_STREAM_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.roaring_byte_len,
                max: MAX_ROARING_STREAM_BYTES,
            });
        }
        Ok(())
    }
}

/// 64-byte virtual or guest-physical memory segment descriptor.
/// Carries an optional 32-byte BLAKE3 Venti score so `QTIMMUTABLE` segments bypass wire transfer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirtySegmentDesc {
    pub base_page: u64,
    pub page_count: u64,
    pub seg_flags: u16,
    pub volatility: VolatilityClass,
    pub backing_score: [u8; 32],
}

impl DirtySegmentDesc {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&self.base_page.to_le_bytes());
        out[8..16].copy_from_slice(&self.page_count.to_le_bytes());
        out[16..18].copy_from_slice(&self.seg_flags.to_le_bytes());
        out[18] = self.volatility as u8;
        // out[19..32] reserved = 0
        out[32..64].copy_from_slice(&self.backing_score);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[19..32])?;
        let mut backing_score = [0u8; 32];
        backing_score.copy_from_slice(&buf[32..64]);

        let desc = Self {
            base_page: read_u64_le(buf, 0),
            page_count: read_u64_le(buf, 8),
            seg_flags: read_u16_le(buf, 16),
            volatility: VolatilityClass::from_u8(buf[18])?,
            backing_score,
        };
        desc.validate()?;
        Ok(desc)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.seg_flags & !SEG_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.seg_flags as u32));
        }
        if self.base_page.checked_add(self.page_count).is_none() {
            return Err(MigWireError::CountExceedsCeiling { count: u32::MAX, max: 0 });
        }
        let has_score = !is_all_zero_32(&self.backing_score);
        if (self.seg_flags & SEG_FLAG_VENTI_BACKED) != 0 {
            if !has_score || self.volatility != VolatilityClass::Immutable {
                return Err(MigWireError::MissingVentiScore);
            }
        } else if has_score {
            return Err(MigWireError::UnexpectedVentiScore);
        }
        Ok(())
    }
}

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RoaringContainerKind {
    Array  = 1, // <= 4096 entries of u16 LE (2B each)
    Bitmap = 2, // Fixed 8192 bytes (65,536 bits)
    Run    = 3, // u16 run pairs `(start_le, len_minus_1_le)` (4B each)
}

impl RoaringContainerKind {
    pub const fn from_u8(v: u8) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::Array),
            2 => Ok(Self::Bitmap),
            3 => Ok(Self::Run),
            _ => Err(MigWireError::InvalidRoaringContainer),
        }
    }
}

/// 16-byte header preceding each 256 MiB (`65,536 * 4 KiB`) Roaring Bitmap container.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RoaringContainerHdr {
    pub high_key: u32,               // Upper page chunk index (`page_idx >> 16`)
    pub kind: RoaringContainerKind,
    pub cardinality_minus_one: u16,  // 0..=65535 -> represents 1..=65536 dirty pages
    pub payload_byte_len: u32,       // Unpadded payload bytes (padded to 8B on wire)
}

impl RoaringContainerHdr {
    pub const LEN: usize = 16;

    pub fn padded_record_len(&self) -> Result<usize, MigWireError> {
        let aligned = align_up_8_u32(self.payload_byte_len)
            .ok_or(MigWireError::InvalidRoaringContainer)?;
        Ok(Self::LEN + (aligned as usize))
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.high_key.to_le_bytes());
        out[4] = self.kind as u8;
        out[5] = 0; // reserved
        out[6..8].copy_from_slice(&self.cardinality_minus_one.to_le_bytes());
        out[8..12].copy_from_slice(&self.payload_byte_len.to_le_bytes());
        // out[12..16] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[5] != 0 {
            return Err(MigWireError::NonZeroReserved);
        }
        check_all_zero(&buf[12..16])?;

        let hdr = Self {
            high_key: read_u32_le(buf, 0),
            kind: RoaringContainerKind::from_u8(buf[4])?,
            cardinality_minus_one: read_u16_le(buf, 6),
            payload_byte_len: read_u32_le(buf, 8),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        let card = (self.cardinality_minus_one as u32) + 1;
        match self.kind {
            RoaringContainerKind::Array => {
                if card > 4096 || self.payload_byte_len != card * 2 {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
            RoaringContainerKind::Bitmap => {
                if card <= 4096 || self.payload_byte_len != 8192 {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
            RoaringContainerKind::Run => {
                if self.payload_byte_len == 0
                    || (self.payload_byte_len & 0x3) != 0
                    || self.payload_byte_len > 8192
                {
                    return Err(MigWireError::InvalidRoaringContainer);
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// 2. Process Snapshot Header & FD Table (`/proc/<pid>/snap`)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ProcSnapHeader {
    pub arch: MigArch,
    pub proc_sec_flags: u32,
    pub pid: u32,
    pub thread_count: u16,
    pub fd_count: u16,
    pub ns_mount_count: u16,
    pub ureg_blob_bytes: u32,
    pub ns_blob_bytes: u32,
}

impl ProcSnapHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_PSNAP_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12..16].copy_from_slice(&self.proc_sec_flags.to_le_bytes());
        out[16..20].copy_from_slice(&self.pid.to_le_bytes());
        out[20..22].copy_from_slice(&self.thread_count.to_le_bytes());
        out[22..24].copy_from_slice(&self.fd_count.to_le_bytes());
        out[24..26].copy_from_slice(&self.ns_mount_count.to_le_bytes());
        // out[26..28] reserved = 0
        out[28..32].copy_from_slice(&self.ureg_blob_bytes.to_le_bytes());
        out[32..36].copy_from_slice(&self.ns_blob_bytes.to_le_bytes());
        // out[36..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_PSNAP_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[26..28])?;
        check_all_zero(&buf[36..64])?;

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            proc_sec_flags: read_u32_le(buf, 12),
            pid: read_u32_le(buf, 16),
            thread_count: read_u16_le(buf, 20),
            fd_count: read_u16_le(buf, 22),
            ns_mount_count: read_u16_le(buf, 24),
            ureg_blob_bytes: read_u32_le(buf, 28),
            ns_blob_bytes: read_u32_le(buf, 32),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.proc_sec_flags & !PROC_SEC_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.proc_sec_flags));
        }
        if (self.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(MigWireError::NonMigratablePrivateProcess);
        }
        if self.thread_count == 0 || self.thread_count > MAX_SNAP_THREADS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.thread_count as u32,
                max: MAX_SNAP_THREADS as u32,
            });
        }
        if self.fd_count > MAX_SNAP_FDS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.fd_count as u32,
                max: MAX_SNAP_FDS as u32,
            });
        }
        if self.ns_mount_count > MAX_SNAP_NS_MOUNTS {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.ns_mount_count as u32,
                max: MAX_SNAP_NS_MOUNTS as u32,
            });
        }
        if (self.ureg_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.ureg_blob_bytes));
        }
        if (self.ns_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.ns_blob_bytes));
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SnapFdPayload {
    /// Migrates via `Treclaim(LIVE_SWAP)` on `MeshLane::Control` (`1` RTT per target server).
    Stateful {
        handle: StatefulHandle,
        lease_generation: u64,
        volatility: VolatilityClass,
        chan_untrusted_wire: bool,
    },
    /// Migrates purely client-side with ZERO RPCs to Venti/Fossil!
    Stateless {
        cap: StatelessCapV2,
    },
    /// Node-local synthetic device (`#c/cons`, `#c/null`, `/mnt/factotum`) rebound locally on target.
    LocalSynthetic {
        dev_letter: u8,
        sub_kind: u8,
    },
}

/// 64-byte open file descriptor snapshot record inside `/proc/<pid>/snap`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SnapFdRecord {
    pub fd: u32,
    pub open_mode: u8,
    pub mount_slot: u16,
    pub offset: u64,
    pub payload: SnapFdPayload,
}

impl SnapFdRecord {
    pub const LEN: usize = 64;

    const KIND_STATEFUL: u8  = 1;
    const KIND_STATELESS: u8 = 2;
    const KIND_LOCAL_SYN: u8 = 3;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fd.to_le_bytes());
        out[5] = self.open_mode;
        out[6..8].copy_from_slice(&self.mount_slot.to_le_bytes());
        out[8..16].copy_from_slice(&self.offset.to_le_bytes());

        match self.payload {
            SnapFdPayload::Stateful {
                handle,
                lease_generation,
                volatility,
                chan_untrusted_wire,
            } => {
                out[4] = Self::KIND_STATEFUL;
                out[16..24].copy_from_slice(&handle.to_wire());
                out[24..32].copy_from_slice(&lease_generation.to_le_bytes());
                out[32] = volatility as u8;
                out[33] = u8::from(chan_untrusted_wire);
            }
            SnapFdPayload::Stateless { ref cap } => {
                out[4] = Self::KIND_STATELESS;
                out[16..16 + STATELESS_CAP_V2_LEN].copy_from_slice(&cap.to_wire());
            }
            SnapFdPayload::LocalSynthetic { dev_letter, sub_kind } => {
                out[4] = Self::KIND_LOCAL_SYN;
                out[16] = dev_letter;
                out[17] = sub_kind;
            }
        }
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        let fd = read_u32_le(buf, 0);
        let kind = buf[4];
        let open_mode = buf[5];
        let mount_slot = read_u16_le(buf, 6);
        let offset = read_u64_le(buf, 8);

        let payload = match kind {
            Self::KIND_STATEFUL => {
                check_all_zero(&buf[34..64])?;
                let mut hw = [0u8; 8];
                hw.copy_from_slice(&buf[16..24]);
                let handle = StatefulHandle::from_wire(hw)?;
                let lease_generation = read_u64_le(buf, 24);
                let volatility = VolatilityClass::from_u8(buf[32])?;
                if buf[33] > 1 {
                    return Err(MigWireError::NonZeroReserved);
                }
                SnapFdPayload::Stateful {
                    handle,
                    lease_generation,
                    volatility,
                    chan_untrusted_wire: buf[33] == 1,
                }
            }
            Self::KIND_STATELESS => {
                check_all_zero(&buf[16 + STATELESS_CAP_V2_LEN..64])?;
                let cap = StatelessCapV2::from_wire(&buf[16..16 + STATELESS_CAP_V2_LEN])?;
                SnapFdPayload::Stateless { cap }
            }
            Self::KIND_LOCAL_SYN => {
                check_all_zero(&buf[18..64])?;
                SnapFdPayload::LocalSynthetic {
                    dev_letter: buf[16],
                    sub_kind: buf[17],
                }
            }
            other => return Err(MigWireError::InvalidFdRecordKind(other)),
        };

        Ok(Self {
            fd,
            open_mode,
            mount_slot,
            offset,
            payload,
        })
    }
}

// ============================================================================
// 3. `#G` VirtIO-GPU Venus State & `r9-venus` Replay Ring (`state.bin` & `R9VR`)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuStateHeader {
    pub ctx_id: u32,
    pub capset_id: u32,
    pub virtio_feature_mask: u64,
    pub next_fence_id: u64,
    pub resource_count: u32,
    pub replay_shm_seg_idx: u16, // Index into DirtySegmentDesc holding `R9VENUS1` ring
}

impl GpuStateHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_GPUST_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.replay_shm_seg_idx.to_le_bytes());
        out[12..16].copy_from_slice(&self.ctx_id.to_le_bytes());
        out[16..20].copy_from_slice(&self.capset_id.to_le_bytes());
        out[20..24].copy_from_slice(&self.resource_count.to_le_bytes());
        out[24..32].copy_from_slice(&self.virtio_feature_mask.to_le_bytes());
        out[32..40].copy_from_slice(&self.next_fence_id.to_le_bytes());
        // out[40..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_GPUST_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            replay_shm_seg_idx: read_u16_le(buf, 10),
            ctx_id: read_u32_le(buf, 12),
            capset_id: read_u32_le(buf, 16),
            resource_count: read_u32_le(buf, 20),
            virtio_feature_mask: read_u64_le(buf, 24),
            next_fence_id: read_u64_le(buf, 32),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.capset_id != VIRTIO_GPU_CAPSET_VENUS {
            return Err(MigWireError::InvalidVenusCapset(self.capset_id));
        }
        if self.next_fence_id == 0 {
            return Err(MigWireError::InvalidFenceCounter);
        }
        if self.resource_count > MAX_GPU_RESOURCES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.resource_count,
                max: MAX_GPU_RESOURCES,
            });
        }
        Ok(())
    }
}

/// 64-byte `#G` kernel resource descriptor (`/dev/gpu/<ctx>/state.bin`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuResourceDesc {
    pub res_id: u32,
    pub blob_mem_type: u16,
    pub flags: u16,
    pub byte_size: u64,
    pub blob_id: u64,
    pub wsys_surface_id: u32,    // Non-zero when GRES_FLAG_RIO_SURFACE is set
    pub venti_score: [u8; 32],   // Non-zero when GRES_FLAG_VENTI_SCORE is set
}

impl GpuResourceDesc {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.res_id.to_le_bytes());
        out[4..6].copy_from_slice(&self.blob_mem_type.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.byte_size.to_le_bytes());
        out[16..24].copy_from_slice(&self.blob_id.to_le_bytes());
        out[24..28].copy_from_slice(&self.wsys_surface_id.to_le_bytes());
        // out[28..32] reserved = 0
        out[32..64].copy_from_slice(&self.venti_score);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[28..32])?;
        let mut venti_score = [0u8; 32];
        venti_score.copy_from_slice(&buf[32..64]);

        let desc = Self {
            res_id: read_u32_le(buf, 0),
            blob_mem_type: read_u16_le(buf, 4),
            flags: read_u16_le(buf, 6),
            byte_size: read_u64_le(buf, 8),
            blob_id: read_u64_le(buf, 16),
            wsys_surface_id: read_u32_le(buf, 24),
            venti_score,
        };
        desc.validate()?;
        Ok(desc)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !GRES_FLAG_KNOWN_MASK) != 0 {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if self.res_id == 0 {
            return Err(MigWireError::CountExceedsCeiling { count: 0, max: 1 });
        }
        if (self.flags & GRES_FLAG_BLOB) != 0 && (self.byte_size & 0xFFF) != 0 {
            return Err(MigWireError::UnalignedLength(self.byte_size as u32));
        }
        let has_score = !is_all_zero_32(&self.venti_score);
        if (self.flags & GRES_FLAG_VENTI_SCORE) != 0 && !has_score {
            return Err(MigWireError::MissingVentiScore);
        }
        if (self.flags & GRES_FLAG_VENTI_SCORE) == 0 && has_score {
            return Err(MigWireError::UnexpectedVentiScore);
        }
        Ok(())
    }
}

/// Header for the `sys/src/lib/r9-venus` idempotent Vulkan creation ring (`SG_SHARED`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayHeader {
    pub record_count: u32,
    pub payload_byte_len: u32,
    pub head_seq: u64,
    pub tail_seq: u64,
}

impl VenusReplayHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_VENUS_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        // out[10..16] reserved = 0
        out[16..20].copy_from_slice(&self.record_count.to_le_bytes());
        out[20..24].copy_from_slice(&self.payload_byte_len.to_le_bytes());
        out[24..32].copy_from_slice(&self.head_seq.to_le_bytes());
        out[32..40].copy_from_slice(&self.tail_seq.to_le_bytes());
        // out[40..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_VENUS_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[10..16])?;
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            record_count: read_u32_le(buf, 16),
            payload_byte_len: read_u32_le(buf, 20),
            head_seq: read_u64_le(buf, 24),
            tail_seq: read_u64_le(buf, 32),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.payload_byte_len & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.payload_byte_len));
        }
        if self.payload_byte_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.payload_byte_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        if self.head_seq > self.tail_seq {
            return Err(MigWireError::CountExceedsCeiling { count: 1, max: 0 });
        }
        Ok(())
    }
}

#[repr(u16)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum VenusCmdKind {
    CreateInstance         = 1,
    CreateDevice           = 2,
    CreateShaderModuleSpv  = 3,
    CreateDescriptorLayout = 4,
    CreatePipelineLayout   = 5,
    CreateComputePipeline  = 6,
    CreateGraphicsPipeline = 7,
    AllocateAndBindBlob    = 8,
    CreateSamplerOrView    = 9,
}

impl VenusCmdKind {
    pub const fn from_u16(v: u16) -> Result<Self, MigWireError> {
        match v {
            1 => Ok(Self::CreateInstance),
            2 => Ok(Self::CreateDevice),
            3 => Ok(Self::CreateShaderModuleSpv),
            4 => Ok(Self::CreateDescriptorLayout),
            5 => Ok(Self::CreatePipelineLayout),
            6 => Ok(Self::CreateComputePipeline),
            7 => Ok(Self::CreateGraphicsPipeline),
            8 => Ok(Self::AllocateAndBindBlob),
            9 => Ok(Self::CreateSamplerOrView),
            _ => Err(MigWireError::InvalidVenusCmdType(v)),
        }
    }
}

/// 16-byte record prefix for each live object-creation command in `r9-venus`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VenusReplayRecordHdr {
    pub cmd_kind: VenusCmdKind,
    pub associated_res_id: u32,
    pub object_handle_id: u64,
    pub venus_pkt_len: u32,
}

impl VenusReplayRecordHdr {
    pub const LEN: usize = 16;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        if self.venus_pkt_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.venus_pkt_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        out[0..2].copy_from_slice(&(self.cmd_kind as u16).to_le_bytes());
        out[2..4].fill(0);
        out[4..8].copy_from_slice(&self.associated_res_id.to_le_bytes());
        // Pack low 32 bits of object_handle_id + 32-bit pkt_len or full 64-bit id?
        // Keep exact 16B header: [0..2]=kind, [2..4]=0, [4..8]=venus_pkt_len, [8..16]=object_handle_id,
        // with associated_res_id carried inside AllocateAndBindBlob payload if needed.
        out[4..8].copy_from_slice(&self.venus_pkt_len.to_le_bytes());
        out[8..16].copy_from_slice(&self.object_handle_id.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[2..4])?;
        let venus_pkt_len = read_u32_le(buf, 4);
        if venus_pkt_len > MAX_VENUS_REPLAY_BYTES {
            return Err(MigWireError::CountExceedsCeiling {
                count: venus_pkt_len,
                max: MAX_VENUS_REPLAY_BYTES,
            });
        }
        Ok(Self {
            cmd_kind: VenusCmdKind::from_u16(read_u16_le(buf, 0))?,
            associated_res_id: 0,
            venus_pkt_len,
            object_handle_id: read_u64_le(buf, 8),
        })
    }
}

// ============================================================================
// 4. `#V` (`r9SL`) MicroVM Architectural Snapshot Header (`/dev/vm/<id>/regs`)
// ============================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VmStateHeader {
    pub arch: MigArch,
    pub vcpu_count: u16,
    pub irqchip_kind: u16,      // 1 = x86_64 LAPIC+IOAPIC, 2 = aarch64 VGICv3
    pub guest_ram_pages: u64,   // 4 KiB guest physical page count
    pub tsc_or_cntvoff: u64,    // Guest virtual timer offset for glitch-free clock continuity
    pub vcpu_blob_bytes: u32,   // 8B-aligned architectural vCPU + CSR array length
    pub irqchip_blob_bytes: u32,// 8B-aligned virtual interrupt controller snapshot length
}

impl VmStateHeader {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_VMSNP_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(self.arch as u16).to_le_bytes());
        out[12..14].copy_from_slice(&self.vcpu_count.to_le_bytes());
        out[14..16].copy_from_slice(&self.irqchip_kind.to_le_bytes());
        out[16..24].copy_from_slice(&self.guest_ram_pages.to_le_bytes());
        out[24..32].copy_from_slice(&self.tsc_or_cntvoff.to_le_bytes());
        out[32..36].copy_from_slice(&self.vcpu_blob_bytes.to_le_bytes());
        out[36..40].copy_from_slice(&self.irqchip_blob_bytes.to_le_bytes());
        // out[40..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_VMSNP_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[40..64])?;

        let hdr = Self {
            arch: MigArch::from_u16(read_u16_le(buf, 10))?,
            vcpu_count: read_u16_le(buf, 12),
            irqchip_kind: read_u16_le(buf, 14),
            guest_ram_pages: read_u64_le(buf, 16),
            tsc_or_cntvoff: read_u64_le(buf, 24),
            vcpu_blob_bytes: read_u32_le(buf, 32),
            irqchip_blob_bytes: read_u32_le(buf, 36),
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if self.vcpu_count == 0 || self.vcpu_count > MAX_VM_VCPUS {
            return Err(MigWireError::InvalidVcpuCount(self.vcpu_count));
        }
        let expected_irqchip = self.arch as u16;
        if self.irqchip_kind != expected_irqchip {
            return Err(MigWireError::UnsupportedArch(self.irqchip_kind));
        }
        if (self.vcpu_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.vcpu_blob_bytes));
        }
        if (self.irqchip_blob_bytes & 0x7) != 0 {
            return Err(MigWireError::UnalignedLength(self.irqchip_blob_bytes));
        }
        Ok(())
    }
}

// ============================================================================
// 5. `Treclaim (136)` / `Rreclaim (137)` Live-Swap Batch Cutover (`MeshLane::Control`)
// ============================================================================

/// 96-byte header (`64B` metadata + `32B` Keyed BLAKE3 `handoff_proof`) carried inside
/// `Opcode::Treclaim (136)` on `MeshLane::Control`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TreclaimBatchHdr {
    pub flags: u16,
    pub entry_count: u16,
    pub batch_nonce: u64,
    pub src_node_id: [u8; 16],
    pub dst_node_id: [u8; 16],
    pub handoff_proof: [u8; 32],
}

impl TreclaimBatchHdr {
    pub const LEN: usize = 96;
    /// Canonical 40-byte slice (`src_node_id || dst_node_id || batch_nonce_le`) bound under
    /// `Keyed_BLAKE3(cap_token, "r9 live fid swap", proof_input)`.
    pub const PROOF_INPUT_LEN: usize = 40;

    pub fn build_proof_input(&self) -> [u8; Self::PROOF_INPUT_LEN] {
        let mut buf = [0u8; Self::PROOF_INPUT_LEN];
        buf[0..16].copy_from_slice(&self.src_node_id);
        buf[16..32].copy_from_slice(&self.dst_node_id);
        buf[32..40].copy_from_slice(&self.batch_nonce.to_le_bytes());
        buf
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_TRECLAIM_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..14].copy_from_slice(&self.entry_count.to_le_bytes());
        // out[14..16] reserved = 0
        out[16..24].copy_from_slice(&self.batch_nonce.to_le_bytes());
        // out[24..32] reserved = 0
        out[32..48].copy_from_slice(&self.src_node_id);
        out[48..64].copy_from_slice(&self.dst_node_id);
        out[64..96].copy_from_slice(&self.handoff_proof);
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_TRECLAIM_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[14..16])?;
        check_all_zero(&buf[24..32])?;

        let mut src_node_id = [0u8; 16];
        let mut dst_node_id = [0u8; 16];
        let mut handoff_proof = [0u8; 32];
        src_node_id.copy_from_slice(&buf[32..48]);
        dst_node_id.copy_from_slice(&buf[48..64]);
        handoff_proof.copy_from_slice(&buf[64..96]);

        let hdr = Self {
            flags: read_u16_le(buf, 10),
            entry_count: read_u16_le(buf, 12),
            batch_nonce: read_u64_le(buf, 16),
            src_node_id,
            dst_node_id,
            handoff_proof,
        };
        hdr.validate()?;
        Ok(hdr)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        if (self.flags & !RECLAIM_FLAG_KNOWN_MASK) != 0
            || (self.flags & RECLAIM_FLAG_LIVE_SWAP) == 0
        {
            return Err(MigWireError::UnknownFlags(self.flags as u32));
        }
        if self.entry_count == 0 {
            return Err(MigWireError::EmptyReclaimBatch);
        }
        if self.entry_count > MAX_RECLAIM_BATCH {
            return Err(MigWireError::CountExceedsCeiling {
                count: self.entry_count as u32,
                max: MAX_RECLAIM_BATCH as u32,
            });
        }
        if self.src_node_id == self.dst_node_id {
            return Err(MigWireError::SameSourceAndTargetNode);
        }
        Ok(())
    }
}

/// 24-byte per-handle record inside `Treclaim(LIVE_SWAP)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ReclaimSwapEntry {
    pub fgrp_fd: u32,
    pub volatility: VolatilityClass,
    pub requested_lease_mode: u8, // 0 = None, 1 = SharedRead, 2 = ExclusiveWrite
    pub handle: StatefulHandle,
    pub expected_lease_gen: u64,
}

impl ReclaimSwapEntry {
    pub const LEN: usize = 24;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        self.validate()?;

        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fgrp_fd.to_le_bytes());
        out[4] = self.volatility as u8;
        out[5] = self.requested_lease_mode;
        // out[6..8] reserved = 0
        out[8..16].copy_from_slice(&self.handle.to_wire());
        out[16..24].copy_from_slice(&self.expected_lease_gen.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[6..8])?;
        let mut hw = [0u8; 8];
        hw.copy_from_slice(&buf[8..16]);

        let entry = Self {
            fgrp_fd: read_u32_le(buf, 0),
            volatility: VolatilityClass::from_u8(buf[4])?,
            requested_lease_mode: buf[5],
            handle: StatefulHandle::from_wire(hw)?,
            expected_lease_gen: read_u64_le(buf, 16),
        };
        entry.validate()?;
        Ok(entry)
    }

    pub fn validate(&self) -> Result<(), MigWireError> {
        // Immutable objects must use zero-RPC 36B StatelessCapV2, never server FID slab swaps!
        if self.volatility == VolatilityClass::Immutable {
            return Err(MigWireError::ImmutableHandleInLiveSwap);
        }
        if self.requested_lease_mode > 2 {
            return Err(MigWireError::UnknownFlags(self.requested_lease_mode as u32));
        }
        Ok(())
    }
}

/// 64-byte response header carried inside `Opcode::Rreclaim (137)` on `MeshLane::Control`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RreclaimBatchHdr {
    pub status: u16,
    pub committed_count: u16,
    pub first_failed_idx: u16,
    pub server_epoch: u16,
    pub batch_nonce: u64,
}

impl RreclaimBatchHdr {
    pub const LEN: usize = 64;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        if self.status > RECLAIM_STATUS_ABORTED_CONFLICT
            || self.committed_count > MAX_RECLAIM_BATCH
        {
            return Err(MigWireError::UnknownFlags(self.status as u32));
        }

        out[..Self::LEN].fill(0);
        out[0..8].copy_from_slice(&R9_RRECLAIM_MAGIC);
        out[8..10].copy_from_slice(&MIG_WIRE_VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&self.status.to_le_bytes());
        out[12..14].copy_from_slice(&self.committed_count.to_le_bytes());
        out[14..16].copy_from_slice(&self.first_failed_idx.to_le_bytes());
        out[16..18].copy_from_slice(&self.server_epoch.to_le_bytes());
        // out[18..24] reserved = 0
        out[24..32].copy_from_slice(&self.batch_nonce.to_le_bytes());
        // out[32..64] reserved = 0
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        if buf[0..8] != R9_RRECLAIM_MAGIC {
            return Err(MigWireError::BadMagic);
        }
        let ver = read_u16_le(buf, 8);
        if ver != MIG_WIRE_VERSION {
            return Err(MigWireError::UnsupportedVersion(ver));
        }
        check_all_zero(&buf[18..24])?;
        check_all_zero(&buf[32..64])?;

        let status = read_u16_le(buf, 10);
        let committed_count = read_u16_le(buf, 12);
        if status > RECLAIM_STATUS_ABORTED_CONFLICT || committed_count > MAX_RECLAIM_BATCH {
            return Err(MigWireError::UnknownFlags(status as u32));
        }

        Ok(Self {
            status,
            committed_count,
            first_failed_idx: read_u16_le(buf, 14),
            server_epoch: read_u16_le(buf, 16),
            batch_nonce: read_u64_le(buf, 24),
        })
    }
}

/// 24-byte per-handle result record inside `Rreclaim (137)`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ReclaimSwapResult {
    pub fgrp_fd: u32,
    pub granted_lease_mode: u8,
    pub active_handle: StatefulHandle,
    pub inherited_lease_gen: u64,
}

impl ReclaimSwapResult {
    pub const LEN: usize = 24;

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, MigWireError> {
        if out.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: out.len() });
        }
        if self.granted_lease_mode > 2 {
            return Err(MigWireError::UnknownFlags(self.granted_lease_mode as u32));
        }
        out[..Self::LEN].fill(0);
        out[0..4].copy_from_slice(&self.fgrp_fd.to_le_bytes());
        out[4] = self.granted_lease_mode;
        // out[5..8] reserved = 0
        out[8..16].copy_from_slice(&self.active_handle.to_wire());
        out[16..24].copy_from_slice(&self.inherited_lease_gen.to_le_bytes());
        Ok(Self::LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MigWireError> {
        if buf.len() < Self::LEN {
            return Err(MigWireError::BufferTooSmall { needed: Self::LEN, got: buf.len() });
        }
        check_all_zero(&buf[5..8])?;
        let granted_lease_mode = buf[4];
        if granted_lease_mode > 2 {
            return Err(MigWireError::UnknownFlags(granted_lease_mode as u32));
        }
        let mut hw = [0u8; 8];
        hw.copy_from_slice(&buf[8..16]);

        Ok(Self {
            fgrp_fd: read_u32_le(buf, 0),
            granted_lease_mode,
            active_handle: StatefulHandle::from_wire(hw)?,
            inherited_lease_gen: read_u64_le(buf, 16),
        })
    }
}

// ============================================================================
// Compile-Time Wire Size Assertions
// ============================================================================

const _: [(); 64] = [(); DirtyMapHeader::LEN];
const _: [(); 64] = [(); DirtySegmentDesc::LEN];
const _: [(); 16] = [(); RoaringContainerHdr::LEN];
const _: [(); 64] = [(); ProcSnapHeader::LEN];
const _: [(); 64] = [(); SnapFdRecord::LEN];
const _: [(); 64] = [(); GpuStateHeader::LEN];
const _: [(); 64] = [(); GpuResourceDesc::LEN];
const _: [(); 64] = [(); VenusReplayHeader::LEN];
const _: [(); 16] = [(); VenusReplayRecordHdr::LEN];
const _: [(); 64] = [(); VmStateHeader::LEN];
const _: [(); 96] = [(); TreclaimBatchHdr::LEN];
const _: [(); 24] = [(); ReclaimSwapEntry::LEN];
const _: [(); 64] = [(); RreclaimBatchHdr::LEN];
const _: [(); 24] = [(); ReclaimSwapResult::LEN];
```

---

## 5. Userspace Sharing Strategy (`migd`, `migctl`, `r9-venus`, `r9sl`)

Because `port/` is the kernel crate (`#![no_std]`) while `sys/src/cmd/migd/` (`libstd_r9`) and `sys/src/lib/r9-venus/` (`#![no_std]` + `alloc`) run in userspace:
* **Zero Duplicate Code Drift:** Extract or re-export the pure wire types via a tiny `#![no_std]`, `#![forbid(unsafe_code)]`, zero-dependency shared crate `wire/migration/` (or re-export directly if `r9-wire` already exists in the workspace alongside `crypto/` and `ds/`), with `port/src/migration_wire.rs` re-exporting it into `port/`.
* If workspace crate count is kept locked (`crypto`, `ds`, `port`, `xtask`), `port/src/migration_wire.rs` remains the canonical single source of truth and `xtask check` asserts byte-identical hash parity against `sys/src/lib/r9-venus/src/migration_wire.rs`.

---

## 6. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.2a (`RED` — Write 10 Normative Wire Pin Tests First):**
   Add the unit test module inside `port/src/migration_wire.rs` (and `gates/tests/migration_wire.rs`) covering positive roundtrips and every adversarial boundary condition below. Confirm `cargo xtask test` fails (`RED`) against stubbed `todo!()` bodies.
2. **Step M.2b (`GREEN` — Implement Codecs & Pause for Owner Diff Review):**
   Land `port/src/migration_wire.rs` and `pub mod migration_wire;` in `port/src/lib.rs`.
   * **Pause for mandatory owner diff review on `port/src/` changes.**
   * Verify `UNSAFE-AUDIT.md` requires zero edits (zero `unsafe` blocks added anywhere).
3. **Step M.2c (`2x GREEN` — Symmetric Workspace & Cross-Target Compilation Check):**
   Run `cargo xtask check` and `cargo xtask test` twice consecutively (`2x GREEN`), including cross-target kernel builds for **both** `x86_64` and `aarch64`.

### Mandatory Unit Test Pins (`cargo xtask test`)

| Test Pin Name | Security / Protocol Invariant Verified |
|---|---|
| `mig_wire_all_14_records_roundtrip_bit_exact` | Encodes and decodes all 14 headers/records across `x86_64` (`MigArch::X86_64`) and `aarch64` (`MigArch::Aarch64`) and verifies exact byte-for-byte idempotence. |
| `mig_wire_rejects_nonzero_reserved_padding_on_every_struct` | Flips each reserved byte one by one across `DirtyMapHeader`, `DirtySegmentDesc`, `ProcSnapHeader`, `SnapFdRecord`, `GpuStateHeader`, `VmStateHeader`, and `TreclaimBatchHdr`; asserts `Err(MigWireError::NonZeroReserved)`. |
| `mig_wire_blocks_private_and_noswap_factotum_processes` | Sets `PROC_SEC_PRIVATE` or `PROC_SEC_NOSWAP` on `DirtyMapHeader` and `ProcSnapHeader`; asserts `Err(MigWireError::NonMigratablePrivateProcess)`. |
| `mig_wire_rejects_unsupported_arch_ids` | Passes `arch_id = 0` and `arch_id = 3` (`riscv64` during parity freeze); asserts `Err(MigWireError::UnsupportedArch(_))`. |
| `mig_wire_enforces_venti_score_iff_immutable_flag_set` | Verifies `SEG_FLAG_VENTI_BACKED` with `[0u8; 32]` fails (`MissingVentiScore`), `SEG_FLAG_VENTI_BACKED` with `VolatilityClass::Leased` fails, and non-zero score without `VENTI` flag fails (`UnexpectedVentiScore`). |
| `mig_wire_roaring_container_validates_array_bitmap_run_bounds` | Verifies `Array` $> 4096$ cardinality fails, `Bitmap` $\neq 8192$ bytes fails, and `padded_record_len()` rounds odd `Array` lengths (`2 * 3 = 6B`) up to `16 + 8 = 24B`. |
| `mig_wire_snap_fd_discriminates_stateful_stateless_and_local` | Roundtrips `StatefulHandle` (`gen = 1`, `chan_untrusted_wire = true`), 36B `StatelessCapV2`, and `LocalSynthetic('#c')`; asserts `StatefulHandle` with `gen == 0` (`[0u8; 8]`) fails via `WireError`. |
| `mig_wire_gpu_rejects_non_venus_capset_zero_fence_and_unaligned_blob` | Verifies `capset_id != 4` fails, `next_fence_id == 0` fails, and `GRES_FLAG_BLOB` with `byte_size = 4097` fails (`UnalignedLength`). |
| `mig_wire_treclaim_rejects_same_node_empty_batch_and_immutable_fids` | Verifies `src_node_id == dst_node_id` fails (`SameSourceAndTargetNode`), `entry_count == 0` or `> 1024` fails, and `ReclaimSwapEntry` carrying `VolatilityClass::Immutable` fails (`ImmutableHandleInLiveSwap`). |
| `mig_wire_treclaim_proof_input_is_canonical_40_bytes` | Pins `TreclaimBatchHdr::build_proof_input()` to `src_node_id[16] \|\| dst_node_id[16] \|\| batch_nonce_le[8]` for Phase M.4 Keyed BLAKE3 verification. |

---

## 7. Files Touched Summary

* `port/src/migration_wire.rs` *(New — `#![no_std]`, `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/lib.rs` *(Expose `pub mod migration_wire;` — **owner diff review required**)*
* `gates/tests/migration_wire.rs` *(New — 10 host gate pin tests)*