# Plan r9 Lock-Free Mesh Connection Telemetry & `meshviz` GPUI Visualizer Specification

* **File:** `docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md`
* **Status:** Subsystem design reference; authoritative unified execution contract in `mesh-telemetry-implementation-plan.md` (integrated `rio-gpui-full-scene` P0–P6 prerequisites, with physical hardware gates pending)
* **Companion Specs:** `Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md`, `../r9-rbac-stacked-acl-spec.md`, `../rio-gpui-full-scene/README.md`, `.planning/rfc-9p2000-aead.md`
* **Target Workspace:** `requaos/r9` (`ds/`, `port/`, `sys/src/cmd/discover/`, `sys/src/cmd/meshviz/`)
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, `#![forbid(unsafe_code)]` in `ds/`, `port/`, `crypto/`, and `sys/` apps, explicit little-endian `EXT_OBINARY` codecs without raw struct pointer casts, symmetric `x86_64` / `aarch64` verification gates)

---

## 1\. Executive Objective & Target Invariant

This specification defines the complete kernel, wire-protocol, RBAC permission, and `r9-gpui` userland implementation required to make the following architectural invariant strictly true across a Plan r9 mesh:

> *"Plan r9 path selection and telemetry use more than latency: every active connection maintains a small lock-free rate accumulator ring capturing rolling throughput, byte counters, inflight window load, and smoothed RTT/jitter statistics exposed directly over `9P2000.aead` (`/net/mesh/<conv>/stats` and `/net/mesh/stats`), allowing any authorized node in the mesh to take a non-locking read on any connection's statistics—and visualize its permitted mesh subgraph and live RBAC congestion-shaping state inside `rio` via `cmd/meshviz` without flooding the network with congestive reads."*

### 1.1 Gap Analysis Against Current Repository State

| Subsystem | Current Repository State | Target State After This Plan |
| :---- | :---- | :---- |
| **Data Structures (`ds/`)** | `ds/src/slab.rs` provides a `#![forbid(unsafe_code)]` 64-byte cache-line-aligned Boehm seqlock generational slab; no rolling bandwidth/RTT accumulator exists. | `ds/src/rate_ring.rs` adds a 16-bucket, cache-line-aligned, lock-free `RateAccumulatorRing` with optimistic seqlock `snapshot(now_ms)` reads and zero mutex contention on hot I/O lanes. |
| **Open-Time `EXT_OBINARY` Plumbing (`port/`)** | `EXT_OBINARY` (`0x0010`) is defined in `9P2000.aead` (`ExtMask` bit 4), but sealed adapters flatten TLVs and `namec` / `devmnt` / `exportfs` do not yet persist per-open binary format negotiation state (Phase 19 `OBIN-01` overlap). | `Chan` and `FidSlot` carry `OMODE_BINARY` negotiated at `Topen`, enabling dual-mode synthetic files (aligned little-endian binary records under `EXT_OBINARY`, human-readable key-value text under `cat` / `rc`). |
| **Path Selection & Failover (`port/`, `cmd/discover`)** | `UnionMountTable` (`port/src/union.rs`) reacts solely to `EXT_DEADLINE` expiry or hard timeouts; `cmd/discover` uses 30s/330s beacon silence (`trigger_alternate_path_probe` is a no-op stub). | Multipath selection scores candidate routes using both smoothed latency (`srtt_us` \+ jitter) and available throughput / `inflight_bytes` headroom from `RateAccumulatorRing`. |
| **Mesh-Wide 9P Telemetry & RBAC (`port/src/devmesh.rs`, `exportfs.rs`)** | `#A` (`/dev/audiostat`) exposes local audio DMA telemetry, while network conversations lack synthetic throughput/RTT files and server-side row filtering. | `/net/mesh/<conv>/stats` (64B) and aggregate `/net/mesh/stats` (96B/edge, including `feedback_scale_q8` at `byte 38` and `EDGE_FLAG_RBAC_SHAPING`) serve `VolatilityClass::Volatile` (`0x80`) zero-lock snapshots, silently filtering rows via `R9RBAC01` (`rbac.policy`) and `EXT_CAP_TOKEN`. |
| **Visual Mesh Inspection (`sys/src/cmd/meshviz/`)** | No graphical topology or link-health visualizer exists for `rio`. | `sys/src/cmd/meshviz/` renders an interactive backend-neutral full-scene force-directed graph using `r9-gpui` \+ `gpui-kit`, including violet RBAC-shaping halos and class multipliers, driven by a self-clocked, congestion-shedding `Tcompound` collector. |

### 1.2 Crate Dependency & Safety Boundaries

```
┌──────────────────────────────────────────────────────────────────────────┐
│ sys/src/cmd/meshviz/  (#![forbid(unsafe_code)], libstd_r9, r9-gpui)      │
│   • Self-clocked single-flight 9P2000.aead Tcompound collector           │
│   • 0.2% link-rate token bucket + EXT_DEADLINE + /dev/wsys quiescence    │
│   • Backend-neutral path primitives, RBAC shaping halo & Plan 9 B3 plumbing │
└────────────────────────────────────┬─────────────────────────────────────┘
                                     │ 9P2000.aead (OREAD + EXT_OBINARY)
                                     ▼
┌──────────────────────────────────────────────────────────────────────────┐
│ port/  (#![no_std], #![forbid(unsafe_code)])                             │
│   • port/src/mesh_stats.rs : Bounds-checked LE codecs (R9CS0001 / R9MS)  │
│   • port/src/devmesh.rs    : /net/mesh/<conv>/stats & /net/mesh/stats    │
│   • port/src/exportfs.rs   : EXT_OBINARY Fid state + R9RBAC01 filtering  │
│   • port/src/union.rs      : Bandwidth + SRTT multipath route scoring    │
└───────────────────┬──────────────────────────────────┬───────────────────┘
                    │                                  │
                    ▼                                  ▼
┌─────────────────────────────────────┐  ┌─────────────────────────────────┐
│ ds/src/{rate_ring.rs, gcra.rs}      │  │ crypto/                         │
│ (#![no_std], #![forbid(unsafe_code)])│  │ (#![no_std], #![forbid(unsafe)])│
│   • 16x64B cache-aligned buckets    │  │   • EXT_CAP_TOKEN verification  │
│   • Boehm seqlock snapshot reader   │  │   • R9RBAC01 PermMask evaluation│
│   • CachedFeedbackCell (scale_q8)   │  │                                 │
└─────────────────────────────────────┘  └─────────────────────────────────┘
```

---

## 2\. Wire & Binary Telemetry ABI (`OBIN-01` & RBAC Feedback Compliant)

In accordance with `ADR-008` §2.2 and Phase 19 `OBIN-01`, raw `#[repr(C)]` memory transmutation (`core::slice::from_raw_parts`) is strictly forbidden. All binary telemetry records use explicit little-endian field encoders/decoders (`to_le_bytes` / `from_le_bytes`), versioned magic headers, explicit zero padding, and deterministic truncation rules.

### 2.1 Per-Connection Binary Record: `ConnStatWire` (64 Bytes)

Returned when reading `/net/mesh/<conv>/stats` or `/net/tcp/<conv>/stats` at `offset == 0` on a file descriptor opened with `EXT_OBINARY` (`0x0010`). Fits in a single 64-byte CPU cache line.

| Byte Offset | Field | Type | Description |
| :---- | :---- | :---- | :---- |
| `0..8` | `magic` | `[u8; 8]` | `*b"R9CS0001"` (Version 1 per-connection stat magic). |
| `8..12` | `window_ms` | `u32 LE` | Effective rolling ring window covered by completed buckets (typically `960 ms` for 15 completed `64 ms` buckets). |
| `12..16` | `flags` | `u32 LE` | Bitmask: `0x01` Control active, `0x02` Metadata active, `0x04` BulkPage active, `0x08` `SOFT_MOUNT`, `0x10` Degraded, `0x20` Rekeying, `0x40` Multi-hop relay, `0x80` RBAC congestion shaping active. |
| `16..24` | `rx_bps` | `u64 LE` | Rolling ingress payload \+ framing rate in bytes/second over `window_ms`. |
| `24..32` | `tx_bps` | `u64 LE` | Rolling egress payload \+ framing rate in bytes/second over `window_ms`. |
| `32..40` | `total_rx_bytes` | `u64 LE` | Monotonic cumulative ingress bytes since conversation allocation. |
| `40..48` | `total_tx_bytes` | `u64 LE` | Monotonic cumulative egress bytes since conversation allocation. |
| `48..52` | `srtt_us` | `u32 LE` | Jacobson/Karels smoothed round-trip time in microseconds ($\frac{7}{8}\text{SRTT} + \frac{1}{8}R$). |
| `52..56` | `rttvar_us` | `u32 LE` | Smoothed mean deviation / jitter in microseconds (\$\\frac{3}{4}\\text{RTTVAR} \+ \\frac{1}{4} |
| `56..60` | `min_rtt_us` | `u32 LE` | Windowed minimum propagation RTT in microseconds (bufferbloat baseline). |
| `60..64` | `inflight_bytes` | `u32 LE` | Current unacknowledged outbound bytes across all three `MeshLane`s. |

#### Plain-Text Fallback Format (Standard `OREAD` Without `EXT_OBINARY`)

Opening `/net/mesh/<conv>/stats` without `EXT_OBINARY` formats clean Plan 9 key-value pairs compatible with `cat`, `awk`, and `rc` scripts (matching `#A` `/dev/audiostat` conventions):

```
version 1
window_ms 960
flags 0x00000007
rx_bps 124851200
tx_bps 4194304
total_rx 8941023232
total_tx 312094720
srtt_us 412
rttvar_us 38
min_rtt_us 380
inflight_bytes 65536
drops 0
```

### 2.2 Aggregate Node Edge Table: `MeshEdgeStatWire` (96 Bytes / Edge)

Returned when reading `/net/mesh/stats` with `EXT_OBINARY`. Emits a packed sequence of $K$ 96-byte records representing every active conversation on that node **for which the caller's `EXT_CAP_TOKEN` holds `PermMask::READ`**. This 96-byte layout is shared byte-for-byte with `Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md` §7.

* **Truncation Rule:** If the client supplies a `Tread` count $C$, the kernel emits at most $\lfloor C / 96 \rfloor \times 96$ bytes—never splitting a 96-byte record across a partial boundary.
* **Volatility Contract:** Both `/net/mesh/stats` and `/net/mesh/<conv>/stats` advertise `EXT_QID_VOLATILITY` with `VolatilityClass::Volatile` (`0x80`), `granted_mode = 0` (`None`), and `FrameFlags::PAGE_ALIGNED = 0` on `MeshLane::Metadata` so remote page caches never retain stale snapshots or pad small reads out to 4 KiB.

| Byte Offset | Field | Type | Description |
| :---- | :---- | :---- | :---- |
| `0..4` | `magic` | `[u8; 4]` | `*b"R9MS"` (Mesh Edge Stat v1). |
| `4..8` | `conv_id` | `u32 LE` | Local `/net/mesh/<conv>` directory index. |
| `8..24` | `peer_node_id` | `[u8; 16]` | `BLAKE3_128("r9 mesh node id" || peer_static_x25519)` of remote endpoint. |
| `24..28` | `owner_uid` | `u32 LE` | Owning `principal_uid` (`0xFFFF_FFFF` for shared system-pooled channel). |
| `28` | `auth_tier` | `u8` | `0` \= `GROUP_ANON`, `1` \= `roads` Federated, `2` \= Domain `MeshCert`. |
| `29` | `active_lanes` | `u8` | Bitmask: `0x01` Control, `0x02` Metadata, `0x04` BulkPage. |
| `30..32` | `state_flags` | `u16 LE` | `0x01` SoftMount, `0x02` Degraded, `0x04` Rekeying, `0x08` MultiHopRelay, `0x10` `EDGE_FLAG_RBAC_SHAPING` (set when RBAC feedback scaling `< 1.00x` or active window throttles `> 0`). |
| `32..36` | `window_ms` | `u32 LE` | Effective ring accumulation window in milliseconds. |
| `36..38` | `hop_count_est` | `u16 LE` | Observed `MeshRouteHeader` hop count (`1` \= direct neighbor). |
| `38` | `feedback_scale_q8` | `u8` | Diagnostic Class-3 (`ScavengerAnon`) RBAC feedback scale from `CachedFeedbackCell::diagnostic_scavenger_scale_q8()` (`255 = 1.00x`, `191 = 0.75x`, `38 = 0.15x`, `13 = 0.05x`). Defaults to `255` when uncongested. |
| `39` | `pad0` | `u8` | Explicit `0` alignment byte (verified zero on decode). |
| `40..48` | `rx_bps` | `u64 LE` | Rolling RX throughput (bytes/sec). |
| `48..56` | `tx_bps` | `u64 LE` | Rolling TX throughput (bytes/sec). |
| `56..64` | `total_rx_bytes` | `u64 LE` | Cumulative RX bytes. |
| `64..72` | `total_tx_bytes` | `u64 LE` | Cumulative TX bytes. |
| `72..76` | `srtt_us` | `u32 LE` | Smoothed RTT in microseconds. |
| `76..80` | `rttvar_us` | `u32 LE` | Smoothed RTT variance / jitter in microseconds. |
| `80..84` | `min_rtt_us` | `u32 LE` | Windowed baseline minimum RTT in microseconds. |
| `84..88` | `inflight_bytes` | `u32 LE` | Current unacknowledged bytes in flight. |
| `88..92` | `drop_count` | `u32 LE` | Cumulative `EXT_DEADLINE` expiries \+ replay/MAC drops on this conversation. |
| `92..96` | `policy_seq` | `u32 LE` | Node's active `R9RBAC01` `policy_seq` at snapshot generation time. |

---

## 3\. Lock-Free Rate Accumulator Ring (`ds/src/rate_ring.rs`)

### 3.1 Concurrency & Memory Ordering Model

`ds/src/rate_ring.rs` obeys `#![no_std]` and `#![forbid(unsafe_code)]`. It uses **16 cache-line-aligned (`#[repr(align(64))]`) time buckets**, each spanning $2^6 = 64\text{ ms}$ (`1,024 ms` total ring horizon):

1. **Zero-Lock Hot Path (`record_rx`, `record_tx`, `record_rtt_us`):**
   * Computes `bucket_tick = now_ms >> 6` and `idx = (bucket_tick as usize) & 15`.
   * Fast path (same `64 ms` tick): If `bucket.tick.load(Ordering::Acquire) == bucket_tick`, performs lock-free `fetch_add` (`Ordering::Relaxed`) on `rx_bytes` / `tx_bytes`. No mutex, spinlock, or disabling of interrupts is ever required.
   * Bucket rotation (once every `64 ms`): Uses `compare_exchange` on `bucket.seq` (`even -> odd`) to claim rotation ownership, zeroes stale counters, stores the new `bucket_tick`, and releases `bucket.seq` (`odd -> even` with `Ordering::Release`). Concurrent writers losing the rotation race still safely `fetch_add` once the new tick settles or fold into cumulative totals.
2. **Non-Locking Reader (`snapshot`):**
   * Any local CPU core or remote `exportfs` worker thread reads all 16 buckets via an optimistic Boehm seqlock retry loop (bounded to 4 attempts per bucket before treating a concurrently rotating bucket as zero-width, guaranteeing wait-free forward progress even if a writer core takes an interrupt mid-rotation).
   * Excludes the currently active partial bucket (`b_tick == current_tick`) from the rate denominator unless it is the *only* bucket with traffic, eliminating saw-tooth quantization jitter and yielding a stable `960 ms` (`15 * 64 ms`) sliding rate window.

### 3.2 Complete Source: `ds/src/rate_ring.rs`

```rust
// ds/src/rate_ring.rs
#![no_std]
#![forbid(unsafe_code)]

//! Lock-free, cache-line-aligned sliding-window throughput and RTT accumulator ring.
//!
//! Designed for per-connection embedding in `port/src/devmesh.rs`, `devip.rs`,
//! `devmnt.rs`, and `exportfs.rs`. Supports concurrent multi-lane writers (`Control`,
//! `Metadata`, `BulkPage`) and wait-free non-locking 9P snapshot readers.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Number of time-sliced buckets in the ring (power of two for mask indexing).
pub const RING_BUCKETS: usize = 16;
/// Bit shift converting monotonic milliseconds to bucket ticks (`1 << 6 = 64 ms`).
pub const BUCKET_SHIFT_MS: u64 = 6;
/// Width of each bucket in milliseconds.
pub const BUCKET_WIDTH_MS: u64 = 1 << BUCKET_SHIFT_MS;
/// Number of completed historical buckets summed in steady state (`15 * 64 = 960 ms`).
pub const COMPLETED_WINDOW_BUCKETS: u64 = (RING_BUCKETS as u64) - 1;
/// Bounded optimistic seqlock retries so readers remain strictly wait-free.
const MAX_SEQLOCK_PROBES: usize = 4;

/// Cache-line-isolated 64-byte time bucket preventing false sharing across adjacent ticks.
#[repr(align(64))]
pub struct RateBucket {
    /// Even = quiescent/readable; Odd = bucket epoch rotation in progress.
    seq: AtomicU32,
    rtt_samples: AtomicU32,
    tick: AtomicU64,
    rx_bytes: AtomicU64,
    tx_bytes: AtomicU64,
    rtt_sum_us: AtomicU64,
}

impl RateBucket {
    pub const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            rtt_samples: AtomicU32::new(0),
            tick: AtomicU64::new(0),
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            rtt_sum_us: AtomicU64::new(0),
        }
    }

    /// Ensures this bucket represents `target_tick`, rotating and clearing stale epochs
    /// without blocking other cores.
    #[inline]
    fn ensure_tick(&self, target_tick: u64) -> bool {
        let observed_tick = self.tick.load(Ordering::Acquire);
        if observed_tick == target_tick {
            return (self.seq.load(Ordering::Acquire) & 1) == 0;
        }
        if observed_tick > target_tick {
            // Clock skew or delayed writer from previous tick; skip bucket mutation.
            return false;
        }

        let s = self.seq.load(Ordering::Acquire);
        if (s & 1) != 0 {
            // Another lane writer is rotating this bucket right now (~few nanoseconds).
            return false;
        }

        if self
            .seq
            .compare_exchange(s, s.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.rx_bytes.store(0, Ordering::Relaxed);
            self.tx_bytes.store(0, Ordering::Relaxed);
            self.rtt_sum_us.store(0, Ordering::Relaxed);
            self.rtt_samples.store(0, Ordering::Relaxed);
            self.tick.store(target_tick, Ordering::Release);
            self.seq.store(s.wrapping_add(2), Ordering::Release);
            true
        } else {
            self.tick.load(Ordering::Acquire) == target_tick
                && (self.seq.load(Ordering::Acquire) & 1) == 0
        }
    }

    /// Optimistic non-locking seqlock read of a single bucket.
    #[inline]
    fn read_coherent(&self) -> Option<(u64, u64, u64, u64, u32)> {
        for _ in 0..MAX_SEQLOCK_PROBES {
            let s1 = self.seq.load(Ordering::Acquire);
            if (s1 & 1) != 0 {
                core::hint::spin_loop();
                continue;
            }
            let tick = self.tick.load(Ordering::Relaxed);
            let rx = self.rx_bytes.load(Ordering::Relaxed);
            let tx = self.tx_bytes.load(Ordering::Relaxed);
            let rtt_sum = self.rtt_sum_us.load(Ordering::Relaxed);
            let rtt_cnt = self.rtt_samples.load(Ordering::Relaxed);

            // Acquire fence ordering all payload loads prior to final seq check.
            core::sync::atomic::fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Relaxed);
            if s1 == s2 {
                return Some((tick, rx, tx, rtt_sum, rtt_cnt));
            }
        }
        None
    }
}

/// Coherent value snapshot produced by [`RateAccumulatorRing::snapshot`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct RateRingSnapshot {
    pub window_ms: u32,
    pub flags: u32,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub drop_count: u32,
}

/// Per-connection lock-free rate and RTT telemetry accumulator.
#[repr(align(64))]
pub struct RateAccumulatorRing {
    buckets: [RateBucket; RING_BUCKETS],
    total_rx_bytes: AtomicU64,
    total_tx_bytes: AtomicU64,
    /// Packed `(srtt_us: u32 << 32) | (rttvar_us: u32)` updated via lock-free CAS loop.
    packed_rtt_state: AtomicU64,
    /// Packed `(min_epoch_tick: u32 << 32) | (min_rtt_us: u32)` decaying every 16 seconds.
    packed_min_rtt: AtomicU64,
    inflight_bytes: AtomicU32,
    drop_count: AtomicU32,
    state_flags: AtomicU32,
}

impl RateAccumulatorRing {
    pub const fn new() -> Self {
        Self {
            buckets: [
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
                RateBucket::new(),
            ],
            total_rx_bytes: AtomicU64::new(0),
            total_tx_bytes: AtomicU64::new(0),
            packed_rtt_state: AtomicU64::new(0),
            packed_min_rtt: AtomicU64::new(0),
            inflight_bytes: AtomicU32::new(0),
            drop_count: AtomicU32::new(0),
            state_flags: AtomicU32::new(0),
        }
    }

    /// Records authenticated ingress bytes on any `MeshLane`. Zero locks taken.
    #[inline]
    pub fn record_rx(&self, now_ms: u64, bytes: usize) {
        let b = bytes as u64;
        self.total_rx_bytes.fetch_add(b, Ordering::Relaxed);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let bucket = &self.buckets[(tick as usize) & (RING_BUCKETS - 1)];
        if bucket.ensure_tick(tick) {
            bucket.rx_bytes.fetch_add(b, Ordering::Relaxed);
        }
    }

    /// Records outbound frame transmit bytes and optionally increments inflight tracking.
    #[inline]
    pub fn record_tx(&self, now_ms: u64, bytes: usize, track_inflight: bool) {
        let b = bytes as u64;
        self.total_tx_bytes.fetch_add(b, Ordering::Relaxed);
        if track_inflight {
            let add32 = (bytes.min(u32::MAX as usize)) as u32;
            let _ = self
                .inflight_bytes
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                    Some(cur.saturating_add(add32))
                });
        }
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let bucket = &self.buckets[(tick as usize) & (RING_BUCKETS - 1)];
        if bucket.ensure_tick(tick) {
            bucket.tx_bytes.fetch_add(b, Ordering::Relaxed);
        }
    }

    /// Retires acknowledged outbound request bytes when matching `R-message` arrives.
    #[inline]
    pub fn retire_inflight(&self, bytes: usize) {
        let sub32 = (bytes.min(u32::MAX as usize)) as u32;
        let _ = self
            .inflight_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(sub32))
            });
    }

    /// Records a tag-matched `T-msg -> R-msg` round-trip sample in microseconds.
    /// Updates Jacobson/Karels EWMA (`srtt_us`, `rttvar_us`) and windowed `min_rtt_us`.
    pub fn record_rtt_us(&self, now_ms: u64, sample_us: u32) {
        let clamped_us = sample_us.max(1);
        let tick = now_ms >> BUCKET_SHIFT_MS;
        let bucket = &self.buckets[(tick as usize) & (RING_BUCKETS - 1)];
        if bucket.ensure_tick(tick) {
            bucket.rtt_sum_us.fetch_add(clamped_us as u64, Ordering::Relaxed);
            bucket.rtt_samples.fetch_add(1, Ordering::Relaxed);
        }

        // 1. Update packed Jacobson/Karels EWMA: SRTT <- 7/8 SRTT + 1/8 R; RTTVAR <- 3/4 RTTVAR + 1/4 |SRTT - R|
        let _ = self.packed_rtt_state.fetch_update(
            Ordering::Release,
            Ordering::Relaxed,
            |packed| {
                let prev_srtt = (packed >> 32) as u32;
                let prev_var = (packed & 0xFFFF_FFFF) as u32;
                let (next_srtt, next_var) = if prev_srtt == 0 {
                    (clamped_us, clamped_us / 2)
                } else {
                    let diff = prev_srtt.abs_diff(clamped_us);
                    let var = ((prev_var as u64 * 3 + diff as u64) >> 2) as u32;
                    let srtt = ((prev_srtt as u64 * 7 + clamped_us as u64) >> 3) as u32;
                    (srtt.max(1), var.max(1))
                };
                Some(((next_srtt as u64) << 32) | (next_var as u64))
            },
        );

        // 2. Update windowed minimum propagation RTT (rotates baseline every 256 ticks ~= 16.38s)
        let min_epoch = ((tick >> 8) & 0xFFFF_FFFF) as u32;
        let _ = self.packed_min_rtt.fetch_update(
            Ordering::Release,
            Ordering::Relaxed,
            |packed| {
                let cur_epoch = (packed >> 32) as u32;
                let cur_min = (packed & 0xFFFF_FFFF) as u32;
                let next_min = if cur_min == 0 || cur_epoch != min_epoch || clamped_us < cur_min {
                    clamped_us
                } else {
                    cur_min
                };
                Some(((min_epoch as u64) << 32) | (next_min as u64))
            },
        );
    }

    /// Records an `EXT_DEADLINE` drop, soft-mount timeout, or replay rejection.
    #[inline]
    pub fn record_drop(&self) {
        self.drop_count.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn set_flags(&self, mask: u32) {
        self.state_flags.fetch_or(mask, Ordering::Relaxed);
    }

    #[inline]
    pub fn clear_flags(&self, mask: u32) {
        self.state_flags.fetch_and(!mask, Ordering::Relaxed);
    }

    /// Executes a completely non-locking, wait-free read across all 16 time buckets.
    pub fn snapshot(&self, now_ms: u64) -> RateRingSnapshot {
        let current_tick = now_ms >> BUCKET_SHIFT_MS;
        let oldest_valid_tick = current_tick.saturating_sub(COMPLETED_WINDOW_BUCKETS);

        let mut completed_rx: u64 = 0;
        let mut completed_tx: u64 = 0;
        let mut active_rx: u64 = 0;
        let mut active_tx: u64 = 0;

        for bucket in &self.buckets {
            if let Some((b_tick, rx, tx, _rtt_sum, _rtt_cnt)) = bucket.read_coherent() {
                if b_tick == 0 && current_tick > RING_BUCKETS as u64 {
                    continue;
                }
                if b_tick == current_tick {
                    active_rx = active_rx.saturating_add(rx);
                    active_tx = active_tx.saturating_add(tx);
                } else if b_tick >= oldest_valid_tick && b_tick < current_tick {
                    completed_rx = completed_rx.saturating_add(rx);
                    completed_tx = completed_tx.saturating_add(tx);
                }
            }
        }

        let window_ms = (COMPLETED_WINDOW_BUCKETS * BUCKET_WIDTH_MS) as u32; // 960 ms
        let (rx_bps, tx_bps) = if completed_rx > 0 || completed_tx > 0 {
            (
                completed_rx.saturating_mul(1_000) / (window_ms as u64),
                completed_tx.saturating_mul(1_000) / (window_ms as u64),
            )
        } else if active_rx > 0 || active_tx > 0 {
            // Burst just began inside the current 64 ms bucket: normalize over elapsed sub-tick
            let sub_ms = ((now_ms & (BUCKET_WIDTH_MS - 1)) + 1).max(16);
            (
                active_rx.saturating_mul(1_000) / sub_ms,
                active_tx.saturating_mul(1_000) / sub_ms,
            )
        } else {
            (0, 0)
        };

        let packed_rtt = self.packed_rtt_state.load(Ordering::Acquire);
        let srtt_us = (packed_rtt >> 32) as u32;
        let rttvar_us = (packed_rtt & 0xFFFF_FFFF) as u32;
        let min_rtt_us = (self.packed_min_rtt.load(Ordering::Acquire) & 0xFFFF_FFFF) as u32;

        RateRingSnapshot {
            window_ms,
            flags: self.state_flags.load(Ordering::Relaxed),
            rx_bytes_per_sec: rx_bps,
            tx_bytes_per_sec: tx_bps,
            total_rx_bytes: self.total_rx_bytes.load(Ordering::Relaxed),
            total_tx_bytes: self.total_tx_bytes.load(Ordering::Relaxed),
            srtt_us,
            rttvar_us,
            min_rtt_us,
            inflight_bytes: self.inflight_bytes.load(Ordering::Relaxed),
            drop_count: self.drop_count.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_ring_computes_exact_sliding_throughput_and_ewma_rtt() {
        let ring = RateAccumulatorRing::new();
        // Feed 64 KiB RX + 32 KiB TX in each of 15 completed 64 ms ticks (t = 64..1024 ms)
        for step in 1..=15u64 {
            let t_ms = step * BUCKET_WIDTH_MS;
            ring.record_rx(t_ms, 65_536);
            ring.record_tx(t_ms, 32_768, true);
            ring.retire_inflight(32_768);
            ring.record_rtt_us(t_ms, 400);
        }

        // Sample at t = 16 * 64 ms (tick 16; ticks 1..=15 are the 15 completed buckets = 960 ms)
        let snap = ring.snapshot(16 * BUCKET_WIDTH_MS);
        assert_eq!(snap.window_ms, 960);
        // 15 * 65536 = 983,040 bytes over 0.960 s => 1,024,000 B/s exact
        assert_eq!(snap.rx_bytes_per_sec, 1_024_000);
        assert_eq!(snap.tx_bytes_per_sec, 512_000);
        assert_eq!(snap.total_rx_bytes, 15 * 65_536);
        assert_eq!(snap.inflight_bytes, 0);
        assert_eq!(snap.srtt_us, 400);
        assert_eq!(snap.min_rtt_us, 400);
    }

    #[test]
    fn idle_horizon_ages_out_old_buckets_to_zero_bps() {
        let ring = RateAccumulatorRing::new();
        ring.record_rx(128, 1_000_000);
        // Advance 3 seconds past the 1024 ms ring horizon
        let snap = ring.snapshot(4_096);
        assert_eq!(snap.rx_bytes_per_sec, 0);
        assert_eq!(snap.total_rx_bytes, 1_000_000);
    }
}
```

---

## 4\. Portable Codec, `EXT_OBINARY` Plumbing, RBAC Filtering & Multipath Scoring (`port/`)

### 4.1 Open-Time `EXT_OBINARY` Propagation (`OBIN-01` Prerequisite)

As identified in your Phase 19 `OBIN-01` audit notes, `EXT_OBINARY` (`0x0010`) must not be discarded when sealed frames enter `port/src/aead_loop.rs`, `port/src/devmnt.rs`, or `port/src/exportfs.rs`:

1. **Internal Open Mode Flag (`port/src/chan.rs`):** Reserve `pub const OMODE_BINARY: u16 = 0x0100;` inside `Chan.flag` (distinct from standard 8-bit Plan 9 `OREAD`/`OWRITE`/`OTRUNC`/`ORCLOSE` wire mode bits so legacy 9P mode bytes remain untouched).
2. **`exportfs` & `aead_loop` Open Negotiation (`port/src/exportfs.rs`, `port/src/aead_loop.rs`):** When unpacking a sealed `Topen` or a `Tcompound` `Open` step whose `AeadHeader.ext_mask` has `EXT_OBINARY` (`0x0010`) set, preserve `open_flags.ext_obinary = true` into `namec_open(...)`, setting `OMODE_BINARY` on the resulting `Chan` and `FidSlot`.
3. **`devmnt` Client Forwarding (`port/src/devmnt.rs`):** When userland (or an in-kernel subsystem) opens a remote mounted path with `O_BINARY` / `EXT_OBINARY` (or via a `Tcompound` telemetry probe), `devmnt` attaches the 8-byte zero-value `EXT_OBINARY` TLV (`[0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]`, bit index `4`) to the outbound `Topen` packet and caches `OMODE_BINARY` on the client `Chan`.

### 4.2 Bounds-Checked Binary Wire Codecs (`port/src/mesh_stats.rs`)

```rust
// port/src/mesh_stats.rs
#![no_std]
#![forbid(unsafe_code)]

//! Bounds-checked little-endian wire codecs and text formatters for
//! `/net/mesh/<conv>/stats` (`R9CS0001`, 64B) and `/net/mesh/stats` (`R9MS`, 96B).
//! Shares identical 96-byte layout (including `feedback_scale_q8` at byte 38 and
//! `EDGE_FLAG_RBAC_SHAPING`) with `Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md`.

use core::fmt::Write;
use ds::rate_ring::RateRingSnapshot;

pub const CONN_STAT_MAGIC: [u8; 8] = *b"R9CS0001";
pub const CONN_STAT_LEN: usize = 64;

pub const MESH_EDGE_MAGIC: [u8; 4] = *b"R9MS";
pub const MESH_EDGE_LEN: usize = 96;

/// State flag bits shared across `MeshEdgeStat.state_flags` and `RateRingSnapshot.flags`.
pub const EDGE_FLAG_SOFT_MOUNT: u16   = 1 << 0;
pub const EDGE_FLAG_DEGRADED: u16     = 1 << 1;
pub const EDGE_FLAG_REKEYING: u16     = 1 << 2;
pub const EDGE_FLAG_RELAY_HOP: u16    = 1 << 3;
/// Set when closed-loop RBAC congestion shaping (`CachedFeedbackCell`) is actively scaling
/// any QoS class below `1.00x` (`feedback_scale_q8 < 255`) or window throttles occurred.
pub const EDGE_FLAG_RBAC_SHAPING: u16 = 1 << 4;

/// Nominal uncongested `feedback_scale_q8` (`255 == 1.00x`).
pub const FEEDBACK_SCALE_Q8_NOMINAL: u8 = 255;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshEdgeStat {
    pub conv_id: u32,
    pub peer_node_id: [u8; 16],
    pub owner_uid: u32,
    pub auth_tier: u8,
    pub active_lanes: u8,
    pub state_flags: u16,
    pub hop_count_est: u16,
    /// Diagnostic Class-3 (`ScavengerAnon`) RBAC feedback scale (`255 = 1.00x`, `13 = 0.05x`).
    pub feedback_scale_q8: u8,
    pub policy_seq: u32,
    pub ring: RateRingSnapshot,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StatDecodeError {
    BufferTooShort,
    BadMagic,
    NonZeroReservedPad,
}

/// Encodes a single 64-byte `R9CS0001` record with zero unsafe casts.
pub fn encode_conn_stat_le(snap: &RateRingSnapshot, out: &mut [u8; CONN_STAT_LEN]) {
    out[0..8].copy_from_slice(&CONN_STAT_MAGIC);
    out[8..12].copy_from_slice(&snap.window_ms.to_le_bytes());
    out[12..16].copy_from_slice(&snap.flags.to_le_bytes());
    out[16..24].copy_from_slice(&snap.rx_bytes_per_sec.to_le_bytes());
    out[24..32].copy_from_slice(&snap.tx_bytes_per_sec.to_le_bytes());
    out[32..40].copy_from_slice(&snap.total_rx_bytes.to_le_bytes());
    out[40..48].copy_from_slice(&snap.total_tx_bytes.to_le_bytes());
    out[48..52].copy_from_slice(&snap.srtt_us.to_le_bytes());
    out[52..56].copy_from_slice(&snap.rttvar_us.to_le_bytes());
    out[56..60].copy_from_slice(&snap.min_rtt_us.to_le_bytes());
    out[60..64].copy_from_slice(&snap.inflight_bytes.to_le_bytes());
}

/// Decodes a 64-byte `R9CS0001` record.
pub fn decode_conn_stat_le(buf: &[u8]) -> Result<RateRingSnapshot, StatDecodeError> {
    if buf.len() < CONN_STAT_LEN {
        return Err(StatDecodeError::BufferTooShort);
    }
    if buf[0..8] != CONN_STAT_MAGIC {
        return Err(StatDecodeError::BadMagic);
    }
    Ok(RateRingSnapshot {
        window_ms: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        flags: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        rx_bytes_per_sec: u64::from_le_bytes([
            buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
        ]),
        tx_bytes_per_sec: u64::from_le_bytes([
            buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
        ]),
        total_rx_bytes: u64::from_le_bytes([
            buf[32], buf[33], buf[34], buf[35], buf[36], buf[37], buf[38], buf[39],
        ]),
        total_tx_bytes: u64::from_le_bytes([
            buf[40], buf[41], buf[42], buf[43], buf[44], buf[45], buf[46], buf[47],
        ]),
        srtt_us: u32::from_le_bytes([buf[48], buf[49], buf[50], buf[51]]),
        rttvar_us: u32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]),
        min_rtt_us: u32::from_le_bytes([buf[56], buf[57], buf[58], buf[59]]),
        inflight_bytes: u32::from_le_bytes([buf[60], buf[61], buf[62], buf[63]]),
        drop_count: 0,
    })
}

/// Encodes a 96-byte `R9MS` edge record for `/net/mesh/stats`.
/// Byte 38 carries `feedback_scale_q8`; byte 39 is explicit zero `pad0`.
pub fn encode_mesh_edge_le(edge: &MeshEdgeStat, out: &mut [u8; MESH_EDGE_LEN]) {
    out[0..4].copy_from_slice(&MESH_EDGE_MAGIC);
    out[4..8].copy_from_slice(&edge.conv_id.to_le_bytes());
    out[8..24].copy_from_slice(&edge.peer_node_id);
    out[24..28].copy_from_slice(&edge.owner_uid.to_le_bytes());
    out[28] = edge.auth_tier;
    out[29] = edge.active_lanes;
    out[30..32].copy_from_slice(&edge.state_flags.to_le_bytes());
    out[32..36].copy_from_slice(&edge.ring.window_ms.to_le_bytes());
    out[36..38].copy_from_slice(&edge.hop_count_est.to_le_bytes());
    out[38] = edge.feedback_scale_q8;
    out[39] = 0u8; // Explicit zero pad0
    out[40..48].copy_from_slice(&edge.ring.rx_bytes_per_sec.to_le_bytes());
    out[48..56].copy_from_slice(&edge.ring.tx_bytes_per_sec.to_le_bytes());
    out[56..64].copy_from_slice(&edge.ring.total_rx_bytes.to_le_bytes());
    out[64..72].copy_from_slice(&edge.ring.total_tx_bytes.to_le_bytes());
    out[72..76].copy_from_slice(&edge.ring.srtt_us.to_le_bytes());
    out[76..80].copy_from_slice(&edge.ring.rttvar_us.to_le_bytes());
    out[80..84].copy_from_slice(&edge.ring.min_rtt_us.to_le_bytes());
    out[84..88].copy_from_slice(&edge.ring.inflight_bytes.to_le_bytes());
    out[88..92].copy_from_slice(&edge.ring.drop_count.to_le_bytes());
    out[92..96].copy_from_slice(&edge.policy_seq.to_le_bytes());
}

/// Decodes a single 96-byte `R9MS` edge record, enforcing explicit zero `pad0` at byte 39.
pub fn decode_mesh_edge_le(buf: &[u8]) -> Result<MeshEdgeStat, StatDecodeError> {
    if buf.len() < MESH_EDGE_LEN {
        return Err(StatDecodeError::BufferTooShort);
    }
    if buf[0..4] != MESH_EDGE_MAGIC {
        return Err(StatDecodeError::BadMagic);
    }
    if buf[39] != 0 {
        return Err(StatDecodeError::NonZeroReservedPad);
    }
    let mut peer_node_id = [0u8; 16];
    peer_node_id.copy_from_slice(&buf[8..24]);

    let window_ms = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]);
    let state_flags = u16::from_le_bytes([buf[30], buf[31]]);

    Ok(MeshEdgeStat {
        conv_id: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        peer_node_id,
        owner_uid: u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]),
        auth_tier: buf[28],
        active_lanes: buf[29],
        state_flags,
        hop_count_est: u16::from_le_bytes([buf[36], buf[37]]),
        feedback_scale_q8: buf[38],
        policy_seq: u32::from_le_bytes([buf[92], buf[93], buf[94], buf[95]]),
        ring: RateRingSnapshot {
            window_ms,
            flags: state_flags as u32,
            rx_bytes_per_sec: u64::from_le_bytes([
                buf[40], buf[41], buf[42], buf[43], buf[44], buf[45], buf[46], buf[47],
            ]),
            tx_bytes_per_sec: u64::from_le_bytes([
                buf[48], buf[49], buf[50], buf[51], buf[52], buf[53], buf[54], buf[55],
            ]),
            total_rx_bytes: u64::from_le_bytes([
                buf[56], buf[57], buf[58], buf[59], buf[60], buf[61], buf[62], buf[63],
            ]),
            total_tx_bytes: u64::from_le_bytes([
                buf[64], buf[65], buf[66], buf[67], buf[68], buf[69], buf[70], buf[71],
            ]),
            srtt_us: u32::from_le_bytes([buf[72], buf[73], buf[74], buf[75]]),
            rttvar_us: u32::from_le_bytes([buf[76], buf[77], buf[78], buf[79]]),
            min_rtt_us: u32::from_le_bytes([buf[80], buf[81], buf[82], buf[83]]),
            inflight_bytes: u32::from_le_bytes([buf[84], buf[85], buf[86], buf[87]]),
            drop_count: u32::from_le_bytes([buf[88], buf[89], buf[90], buf[91]]),
        },
    })
}

/// Formats plain-text Plan 9 key-value output into a stack buffer for `cat /net/mesh/<n>/stats`.
pub fn format_conn_stat_text(snap: &RateRingSnapshot, out: &mut [u8; 320]) -> usize {
    struct SliceWriter<'a> {
        buf: &'a mut [u8],
        pos: usize,
    }
    impl<'a> Write for SliceWriter<'a> {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let bytes = s.as_bytes();
            let avail = self.buf.len().saturating_sub(self.pos);
            let n = bytes.len().min(avail);
            self.buf[self.pos..self.pos + n].copy_from_slice(&bytes[..n]);
            self.pos += n;
            Ok(())
        }
    }

    let mut w = SliceWriter { buf: out, pos: 0 };
    let _ = writeln!(
        w,
        "version 1\nwindow_ms {}\nflags 0x{:08x}\nrx_bps {}\ntx_bps {}\ntotal_rx {}\ntotal_tx {}\nsrtt_us {}\nrttvar_us {}\nmin_rtt_us {}\ninflight_bytes {}\ndrops {}",
        snap.window_ms,
        snap.flags,
        snap.rx_bytes_per_sec,
        snap.tx_bytes_per_sec,
        snap.total_rx_bytes,
        snap.total_tx_bytes,
        snap.srtt_us,
        snap.rttvar_us,
        snap.min_rtt_us,
        snap.inflight_bytes,
        snap.drop_count,
    );
    w.pos
}
```

### 4.3 RBAC-Filtered Non-Locking Read Handler (`port/src/devmesh.rs`)

Each `MeshConv` entry inside the synthetic `#I` / `/net/mesh` conversation array is pre-allocated in a fixed, lock-free slot table (`[MeshConvSlot; MAX_MESH_CONVS]`) where `slot.active` is an `AtomicBool`, `slot.rate_ring` is an inline `RateAccumulatorRing`, and `slot.feedback_scale_q8` mirrors `CachedFeedbackCell::diagnostic_scavenger_scale_q8()` (`255` when uncongested or prior to `ds/src/gcra.rs` activation). Reading `/net/mesh/<conv>/stats` or `/net/mesh/stats` **never locks any conversation mutex**.

#### Permission Evaluation Contract (`can_caller_read_conv`)

For every active conversation slot `conv`, `can_caller_read_conv(caller, conv, rbac_policy)` grants `READ` if and only if **all** guardrails pass and **at least one** grant condition holds:

1. **Hard Ceiling & Guardrail Deny (`R9RBAC01`):** Evaluate `effective_perm = rbac_policy.eval(caller.principal_uid, caller.groups_mask, caller.provider_ceiling, ScopeId::net_mesh_conv(conv.conv_id))`. If `effective_perm.contains_deny(PermMask::READ)`, return `false` immediately.
2. **Owner Match:** `caller.principal_uid != UID_ANON && caller.principal_uid == conv.owner_uid`.
3. **Auditor / RBAC Grant:** `(caller.groups_mask & GROUP_AUDIT) != 0` or `effective_perm.allows(PermMask::READ)`.
4. **Shared Enclave Group Intersection:** `conv.required_group_mask != 0 && (caller.groups_mask & conv.required_group_mask) == conv.required_group_mask` (e.g., `larry` and `curly` sharing a `pair_ab` or `dev` conversation, while federated `roads` identities are bounded by `caller.provider_ceiling`).

```rust
// port/src/devmesh.rs (Telemetry QID dispatch & RBAC-filtered read handler excerpt)
#![forbid(unsafe_code)]

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use ds::rate_ring::RateAccumulatorRing;
use crate::mesh_stats::{
    encode_conn_stat_le, encode_mesh_edge_le, format_conn_stat_text, MeshEdgeStat,
    CONN_STAT_LEN, EDGE_FLAG_RBAC_SHAPING, FEEDBACK_SCALE_Q8_NOMINAL, MESH_EDGE_LEN,
};

pub const QID_MESH_AGG_STATS: u64 = 0x0002; // `/net/mesh/stats`
pub const QID_CONV_STATS: u64     = 0x0007; // `/net/mesh/<conv>/stats`

pub const GROUP_AUDIT: u64 = 0x0008;
pub const UID_ANON: u32    = 0xFFFF_FFFE;
pub const UID_SYSTEM: u32  = 0xFFFF_FFFF;

#[derive(Copy, Clone, Debug)]
pub struct CallerCred {
    pub principal_uid: u32,
    pub groups_mask: u64,
    pub provider_ceiling: u64, // All-ones for native Tier-2 MeshCert; provider mask for Tier-1 roads
    pub rbac_allows_mesh_stats: bool,
    pub rbac_explicit_deny: bool,
}

pub struct MeshConvSlot {
    pub active: AtomicBool,
    pub conv_id: u32,
    pub owner_uid: AtomicU32,
    pub required_group_mask: AtomicU64,
    /// Packed `peer_node_id` as two `AtomicU64` words so readers stay 100% lock-free.
    pub peer_id_lo: AtomicU64,
    pub peer_id_hi: AtomicU64,
    /// Packed `(hop_count_est: u16 << 16) | (auth_tier: u8 << 8) | (active_lanes: u8)`.
    pub meta_packed: AtomicU32,
    /// Live diagnostic Class-3 RBAC feedback scale (`255 == 1.00x`, `< 255` when shaping).
    pub feedback_scale_q8: AtomicU8,
    pub rate_ring: RateAccumulatorRing,
}

impl MeshConvSlot {
    #[inline]
    pub fn can_read(&self, caller: &CallerCred) -> bool {
        if !self.active.load(Ordering::Acquire) || caller.rbac_explicit_deny {
            return false;
        }
        let effective_groups = caller.groups_mask & caller.provider_ceiling;
        let owner = self.owner_uid.load(Ordering::Relaxed);

        if caller.principal_uid != UID_ANON && caller.principal_uid == owner {
            return true;
        }
        if (effective_groups & GROUP_AUDIT) != 0 || caller.rbac_allows_mesh_stats {
            return true;
        }
        let req_mask = self.required_group_mask.load(Ordering::Relaxed);
        req_mask != 0 && (effective_groups & req_mask) == req_mask
    }

    #[inline]
    pub fn read_edge_snapshot(&self, now_ms: u64, policy_seq: u32) -> MeshEdgeStat {
        let lo = self.peer_id_lo.load(Ordering::Relaxed).to_le_bytes();
        let hi = self.peer_id_hi.load(Ordering::Relaxed).to_le_bytes();
        let mut peer_node_id = [0u8; 16];
        peer_node_id[0..8].copy_from_slice(&lo);
        peer_node_id[8..16].copy_from_slice(&hi);

        let meta = self.meta_packed.load(Ordering::Relaxed);
        let active_lanes = (meta & 0xFF) as u8;
        let auth_tier = ((meta >> 8) & 0xFF) as u8;
        let hop_count_est = ((meta >> 16) & 0xFFFF) as u16;
        let scale_q8 = self.feedback_scale_q8.load(Ordering::Relaxed);
        let ring = self.rate_ring.snapshot(now_ms);

        let mut state_flags = (ring.flags & 0xFFFF) as u16;
        if scale_q8 < FEEDBACK_SCALE_Q8_NOMINAL {
            state_flags |= EDGE_FLAG_RBAC_SHAPING;
        }

        MeshEdgeStat {
            conv_id: self.conv_id,
            peer_node_id,
            owner_uid: self.owner_uid.load(Ordering::Relaxed),
            auth_tier,
            active_lanes,
            state_flags,
            hop_count_est,
            feedback_scale_q8: scale_q8,
            policy_seq,
            ring,
        }
    }
}

/// Non-locking `Dev::read` handler for `/net/mesh/<conv>/stats`.
pub fn read_conv_stats(
    slot: &MeshConvSlot,
    caller: &CallerCred,
    is_binary: bool,
    offset: u64,
    dst: &mut [u8],
    now_ms: u64,
) -> Result<usize, &'static str> {
    if !slot.can_read(caller) {
        return Err("permission denied");
    }
    let snap = slot.rate_ring.snapshot(now_ms);

    if is_binary {
        if offset != 0 {
            return Ok(0);
        }
        if dst.len() < CONN_STAT_LEN {
            return Err("read buffer smaller than 64B R9CS0001 struct");
        }
        let mut wire = [0u8; CONN_STAT_LEN];
        encode_conn_stat_le(&snap, &mut wire);
        dst[..CONN_STAT_LEN].copy_from_slice(&wire);
        Ok(CONN_STAT_LEN)
    } else {
        let mut text_buf = [0u8; 320];
        let total = format_conn_stat_text(&snap, &mut text_buf);
        let off = (offset as usize).min(total);
        let avail = total - off;
        let n = dst.len().min(avail);
        dst[..n].copy_from_slice(&text_buf[off..off + n]);
        Ok(n)
    }
}

/// Non-locking `Dev::read` handler for aggregate `/net/mesh/stats`.
/// Silently omits conversations outside the caller's RBAC/capability scope (zero topology leakage).
pub fn read_aggregate_mesh_stats(
    convs: &[MeshConvSlot],
    caller: &CallerCred,
    is_binary: bool,
    offset: u64,
    dst: &mut [u8],
    now_ms: u64,
    policy_seq: u32,
) -> Result<usize, &'static str> {
    if is_binary {
        // Binary offset is measured in whole 96-byte records so tiled reads never tear a record.
        if (offset % (MESH_EDGE_LEN as u64)) != 0 {
            return Err("unaligned EXT_OBINARY offset on /net/mesh/stats");
        }
        let skip_records = (offset / (MESH_EDGE_LEN as u64)) as usize;
        let max_records = dst.len() / MESH_EDGE_LEN;
        if max_records == 0 {
            return Ok(0);
        }

        let mut permitted_seen = 0usize;
        let mut emitted = 0usize;
        let mut scratch = [0u8; MESH_EDGE_LEN];

        for slot in convs {
            if !slot.can_read(caller) {
                continue;
            }
            if permitted_seen < skip_records {
                permitted_seen += 1;
                continue;
            }
            if emitted >= max_records {
                break;
            }
            let edge = slot.read_edge_snapshot(now_ms, policy_seq);
            encode_mesh_edge_le(&edge, &mut scratch);
            let out_off = emitted * MESH_EDGE_LEN;
            dst[out_off..out_off + MESH_EDGE_LEN].copy_from_slice(&scratch);
            emitted += 1;
            permitted_seen += 1;
        }
        Ok(emitted * MESH_EDGE_LEN)
    } else {
        // Compact one-line-per-edge table for `cat /net/mesh/stats`
        // Format: `<conv> <peer_hex32> rx_bps=.. tx_bps=.. srtt_us=.. rttvar_us=.. inflight=.. scale_q8=..\n`
        if offset != 0 {
            return Ok(0);
        }
        let mut pos = 0usize;
        for slot in convs {
            if !slot.can_read(caller) {
                continue;
            }
            let edge = slot.read_edge_snapshot(now_ms, policy_seq);
            let line_len = format_edge_text_line(&edge, &mut dst[pos..]);
            if line_len == 0 {
                break;
            }
            pos += line_len;
        }
        Ok(pos)
    }
}

fn format_edge_text_line(edge: &MeshEdgeStat, out: &mut [u8]) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if out.len() < 144 {
        return 0;
    }
    let mut peer_hex = [0u8; 32];
    for (i, b) in edge.peer_node_id.iter().enumerate() {
        peer_hex[i * 2] = HEX[(b >> 4) as usize];
        peer_hex[i * 2 + 1] = HEX[(b & 0x0F) as usize];
    }
    let peer_str = core::str::from_utf8(&peer_hex).unwrap_or("00000000000000000000000000000000");

    struct LineBuf<'a> {
        b: &'a mut [u8],
        n: usize,
    }
    impl<'a> core::fmt::Write for LineBuf<'a> {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let bs = s.as_bytes();
            if self.n + bs.len() > self.b.len() {
                return Err(core::fmt::Error);
            }
            self.b[self.n..self.n + bs.len()].copy_from_slice(bs);
            self.n += bs.len();
            Ok(())
        }
    }
    let mut lb = LineBuf { b: out, n: 0 };
    if core::writeln!(
        lb,
        "{} {} rx_bps={} tx_bps={} srtt_us={} rttvar_us={} inflight={} scale_q8={}",
        edge.conv_id,
        peer_str,
        edge.ring.rx_bytes_per_sec,
        edge.ring.tx_bytes_per_sec,
        edge.ring.srtt_us,
        edge.ring.rttvar_us,
        edge.ring.inflight_bytes,
        edge.feedback_scale_q8
    )
    .is_ok()
    {
        lb.n
    } else {
        0
    }
}
```

### 4.4 Throughput \+ Latency Multipath Route Scoring (`port/src/union.rs` & `cmd/discover`)

To ensure the kernel itself *uses* more than latency when selecting among replica mounts in `UnionMountTable` (`healthy_replicas` Roaring Bitmap) and `devmnt` multipath channels, each candidate connection $c$ is scored for an expected transfer payload of $B_{\text{est}}$ bytes (`512 B` for `Metadata` walks/stats, `65,536 B` for `BulkPage` reads/streams) using its lock-free `RateRingSnapshot`:

$$\text{Cost}_c(B_{\text{est}}) = \text{SRTT}_{c,\mu\text{s}} + 2 \cdot \text{RTTVAR}_{c,\mu\text{s}} + \frac{\big(B_{\text{est}} + \text{inflight}_c\big) \cdot 10^6}{\max\big(\text{BW}_{\text{eff}, c},\ 131\,072\big)} + P_{\text{drop}, c}$$

where effective bandwidth $\text{BW}_{\text{eff}, c} = \max(\text{rx\_bps}_c, \text{tx\_bps}_c, \text{link\_prior\_bps}_c)$ prevents cold/idle high-speed links from appearing slow while penalizing congested links whose `inflight_bytes` and `rttvar_us` are climbing:

```rust
// port/src/union.rs (Multipath completion-time cost estimator)
use ds::rate_ring::RateRingSnapshot;

/// Computes expected request completion cost in microseconds combining propagation RTT,
/// queueing jitter (`2 * rttvar_us`), serialization/queue drain time from observed
/// throughput + inflight load, and deadline-drop penalties. Lower is better.
#[inline]
pub fn score_connection_cost_us(
    snap: &RateRingSnapshot,
    expected_transfer_bytes: u64,
    nominal_floor_bps: u64, // e.g., 12_500_000 (100 Mbps) until traffic establishes ceiling
) -> u64 {
    if (snap.flags & 0x0010) != 0 {
        // Degraded link: push behind all healthy replicas without hard removal
        return u64::MAX / 4;
    }
    let rtt_base_us = if snap.srtt_us == 0 {
        1_000 // Cold link optimistic 1 ms LAN prior until first R-msg sample lands
    } else {
        (snap.srtt_us as u64).saturating_add((snap.rttvar_us as u64).saturating_mul(2))
    };

    let observed_peak_bps = snap.rx_bytes_per_sec.max(snap.tx_bytes_per_sec);
    let eff_bps = observed_peak_bps.max(nominal_floor_bps).max(131_072);
    let queued_plus_req = expected_transfer_bytes.saturating_add(snap.inflight_bytes as u64);
    let drain_time_us = queued_plus_req.saturating_mul(1_000_000) / eff_bps;

    let drop_penalty_us = (snap.drop_count as u64).saturating_mul(25_000);
    rtt_base_us
        .saturating_add(drain_time_us)
        .saturating_add(drop_penalty_us)
}
```

In `sys/src/cmd/discover/main.rs`, `trigger_alternate_path_probe(&peer.node_id)` is likewise wired to open `/net/mesh/stats` with `EXT_OBINARY`, identify alternate conversations to `peer.node_id` with lower `score_connection_cost_us`, and write `"prefer <conv_id>"` to `/srv/<peer>.ctl` when a primary link's `rttvar_us` or `drop_count` spikes—well before the 30-second beacon silence timer fires.

---

## 5\. `sys/src/cmd/meshviz/` — Anti-Congestion GPUI `rio` Visualizer

### 5.1 Six-Layer Anti-Congestion Architecture

To guarantee `meshviz` **never floods the mesh with congestive reads**, even if multiple administrators run `meshviz` simultaneously on a constrained multi-hop wireless or WAN mesh:

1. **Strict Single-Flight Self-Clocking (`in_flight <= 1` per peer):** No periodic blind timer ever queues overlapping reads. Peer $p$'s next sample is scheduled *only after* its previous `Rcompound` returns or hits `EXT_DEADLINE`: $$\Delta t_p = \operatorname{clamp}\Big(500\text{ ms} + 8 \cdot \text{SRTT}_p + 16 \cdot \text{RTTVAR}_p + J_p,\ 350\text{ ms},\ 10\,000\text{ ms}\Big)$$ where $J_p \in [0, 95)\text{ ms}$ is per-sample deterministic BLAKE3/LFSR phase jitter breaking multi-observer synchronization.
2. **Global Fractional Link-Rate Token Bucket ($\le 0.2\%$ Bandwidth Ceiling):** `TelemetryBudget` limits aggregate wire traffic across all remote peers to at most **0.2% ($0.002\times$)** of the local node's observed mesh throughput, clamped between a `1,536 B/s` idle trickle (at most \~1–2 single-RTT `Tcompound` probes/sec across the entire app when the mesh is idle) and `32,768 B/s` on 100GbE fabrics. Local `/net/mesh/stats` reads cost `0` wire bytes and run at `250 ms` (`4 Hz`) straight from RAM.
3. **Relay Queue Shedding via `FrameFlags::SOFT_MOUNT` \+ `EXT_DEADLINE`:** Remote `Tcompound` (`Walk("net/mesh/stats") -> Open(OREAD | EXT_OBINARY) -> Read(0, 7680) -> Clunk`) requests carry `FrameFlags::SOFT_MOUNT` (`0x04`) and `EXT_DEADLINE` set to $\operatorname{clamp}(2 \cdot \max(\text{SRTT}_p, 15\text{ ms}), 30\text{ ms}, 400\text{ ms})$. Any congested intermediate relay deducts local residence time and drops the expired stats packet immediately rather than queueing it behind `BulkPage` Venti or `r9-infer` streams.
4. **Dominating-Node Reciprocal Suppression:** Because `A`'s `MeshEdgeStat` record for `A <-> B` already measures bidirectional `rx_bps`, `tx_bps`, `srtt_us`, and `feedback_scale_q8`, `meshviz` builds a dominating-set cover: leaf peers whose only known attachment is already reported by the local node or a polled high-degree hub are marked covered and skipped for direct remote polling (halving probe count on star/tree tiers such as `term01..02` and `venti01..03`).
5. **`rio` `/dev/wsys` Window Quiescence (`0 B/s` When Unfocused or on Inactive `vdesk`):** Watching `/dev/wsys` window state (matching `cmd/vdbar` and `remote_rio.rs`), `meshviz` sets `budget.window_quiesced = true` whenever the window is hidden, collapsed, or placed on an inactive `vdesk` slot—dropping network telemetry reads to strictly `0 B/s`.
6. **Full-scene rendering and presentation:** `meshviz` follows `../rio-gpui-full-scene/README.md`: Layout computes complete graph geometry, Prepaint builds the complete ordered scene and shared-atlas updates, Paint clears and renders the complete target, and presentation flips the complete target at the backend's release/vsync contract. `cx.notify()` only schedules a frame; it is not a vsync. No damage-rectangle painting, dirty-tile uploads, or partial scanout is permitted.

### 5.2 Subtree Layout (`sys/src/cmd/meshviz/`)

```
sys/src/cmd/meshviz/
├── Cargo.toml
└── src/
    ├── main.rs        # R9Platform bootstrap, CLI flags, rio /dev/wsys quiescence watcher
    ├── wire.rs        # #![forbid(unsafe_code)] R9MS (byte 38 feedback_scale_q8) decoder & peer aliases
    ├── collector.rs   # Self-clocked scheduler, 0.2% token bucket, dominating-leaf pruning, Eperm cache
    ├── layout.rs      # Complete per-frame geometry; incremental spring solver retained only as an optimization
    └── view.rs        # Full-scene r9-gpui + gpui-kit graph, violet RBAC shaping halo & inspector
```

### 5.3 `sys/src/cmd/meshviz/Cargo.toml`

```toml
[package]
name = "meshviz"
version = "0.1.0"
edition = "2024"
description = "Lock-free 9P2000.aead mesh connection graph & telemetry visualizer for rio"

[dependencies]
r9-gpui = { path = "../../lib/r9-gpui" }
gpui = { package = "gpui-pre", path = "../../../vendor/gpui-pre", default-features = false }
gpui-kit = { path = "../../../vendor/gpui-kit", default-features = false, features = ["table", "dock"] }
```

&nbsp;

### 5.4 Wire Decoder & Namespace Discovery (`sys/src/cmd/meshviz/src/wire.rs`)

```rust
// sys/src/cmd/meshviz/src/wire.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MESH_EDGE_MAGIC: [u8; 4] = *b"R9MS";
pub const MESH_EDGE_LEN: usize = 96;

pub const EDGE_FLAG_SOFT_MOUNT: u16   = 1 << 0;
pub const EDGE_FLAG_DEGRADED: u16     = 1 << 1;
pub const EDGE_FLAG_RBAC_SHAPING: u16 = 1 << 4;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct NodeId(pub [u8; 16]);

impl NodeId {
    pub fn short_hex(&self) -> String {
        format!(
            "{:02x}{:02x}{:02x}{:02x}..{:02x}{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[14], self.0[15]
        )
    }

    pub fn full_hex(&self) -> String {
        let mut s = String::with_capacity(32);
        for b in &self.0 {
            use std::fmt::Write;
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    pub fn from_hex32(hex: &str) -> Option<Self> {
        let trimmed = hex.trim();
        if trimmed.len() != 32 {
            return None;
        }
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(out))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedEdge {
    pub conv_id: u32,
    pub peer_node_id: NodeId,
    pub owner_uid: u32,
    pub auth_tier: u8,
    pub active_lanes: u8,
    pub state_flags: u16,
    pub window_ms: u32,
    pub hop_count_est: u16,
    pub feedback_scale_q8: u8,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub drop_count: u32,
    pub policy_seq: u32,
}

impl DecodedEdge {
    pub fn is_degraded(&self) -> bool {
        (self.state_flags & EDGE_FLAG_DEGRADED) != 0
    }
    pub fn is_soft_mount(&self) -> bool {
        (self.state_flags & EDGE_FLAG_SOFT_MOUNT) != 0
    }
    pub fn is_rbac_shaping(&self) -> bool {
        (self.state_flags & EDGE_FLAG_RBAC_SHAPING) != 0 || self.feedback_scale_q8 < 255
    }
}

/// Decodes a packed buffer of 96-byte `R9MS` records returned by `/net/mesh/stats` (`EXT_OBINARY`).
/// Enforces explicit zero `pad0` at byte 39 while reading `feedback_scale_q8` from byte 38.
pub fn decode_edge_table(buf: &[u8]) -> Vec<DecodedEdge> {
    let count = buf.len() / MESH_EDGE_LEN;
    let mut out = Vec::with_capacity(count);

    for idx in 0..count {
        let s = &buf[idx * MESH_EDGE_LEN..(idx + 1) * MESH_EDGE_LEN];
        if s[0..4] != MESH_EDGE_MAGIC || s[39] != 0 {
            continue;
        }
        let mut peer = [0u8; 16];
        peer.copy_from_slice(&s[8..24]);

        out.push(DecodedEdge {
            conv_id: u32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            peer_node_id: NodeId(peer),
            owner_uid: u32::from_le_bytes([s[24], s[25], s[26], s[27]]),
            auth_tier: s[28],
            active_lanes: s[29],
            state_flags: u16::from_le_bytes([s[30], s[31]]),
            window_ms: u32::from_le_bytes([s[32], s[33], s[34], s[35]]),
            hop_count_est: u16::from_le_bytes([s[36], s[37]]),
            feedback_scale_q8: s[38],
            rx_bps: u64::from_le_bytes([s[40], s[41], s[42], s[43], s[44], s[45], s[46], s[47]]),
            tx_bps: u64::from_le_bytes([s[48], s[49], s[50], s[51], s[52], s[53], s[54], s[55]]),
            total_rx_bytes: u64::from_le_bytes([
                s[56], s[57], s[58], s[59], s[60], s[61], s[62], s[63],
            ]),
            total_tx_bytes: u64::from_le_bytes([
                s[64], s[65], s[66], s[67], s[68], s[69], s[70], s[71],
            ]),
            srtt_us: u32::from_le_bytes([s[72], s[73], s[74], s[75]]),
            rttvar_us: u32::from_le_bytes([s[76], s[77], s[78], s[79]]),
            min_rtt_us: u32::from_le_bytes([s[80], s[81], s[82], s[83]]),
            inflight_bytes: u32::from_le_bytes([s[84], s[85], s[86], s[87]]),
            drop_count: u32::from_le_bytes([s[88], s[89], s[90], s[91]]),
            policy_seq: u32::from_le_bytes([s[92], s[93], s[94], s[95]]),
        });
    }
    out
}

/// Discovers mounted peer `/net/mesh/stats` paths and human-readable node aliases
/// inside the user's current private namespace (`/n/peers/<alias>/net/mesh/stats`, `/n/dom/*/peers/*.cert`).
pub fn discover_mounted_peer_endpoints() -> BTreeMap<NodeId, (String, PathBuf)> {
    let mut map = BTreeMap::new();
    let peers_root = Path::new("/n/peers");
    if let Ok(entries) = fs::read_dir(peers_root) {
        for entry in entries.flatten() {
            let alias = entry.file_name().to_string_lossy().into_owned();
            let id_path = entry.path().join("dev/nodeid");
            let stats_path = entry.path().join("net/mesh/stats");
            if let Ok(hex) = fs::read_to_string(&id_path) {
                if let Some(node_id) = NodeId::from_hex32(&hex) {
                    map.insert(node_id, (alias, stats_path));
                }
            } else if let Some(node_id) = NodeId::from_hex32(&alias) {
                map.insert(node_id, (node_id.short_hex(), stats_path));
            }
        }
    }
    map
}
```

### 5.5 Self-Clocked Anti-Congestion Collector (`sys/src/cmd/meshviz/src/collector.rs`)

```rust
// sys/src/cmd/meshviz/src/collector.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::wire::{decode_edge_table, DecodedEdge, NodeId, MESH_EDGE_LEN};

pub const HISTORY_SAMPLES: usize = 60;
const MAX_STATS_READ_BYTES: usize = 80 * MESH_EDGE_LEN; // 7,680 B (sub-8KB Metadata frame)

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PeerAccessState {
    Readable,
    /// Cached on `PermissionDenied`; never re-probed until `rbac_policy_seq` increments.
    DeniedAtPolicySeq(u32),
    /// Exponential backoff on `EXT_DEADLINE` expiry or soft-mount timeout.
    Degraded { consecutive_drops: u8 },
}

#[derive(Clone, Debug)]
pub struct PeerTarget {
    pub node_id: NodeId,
    pub alias: String,
    pub stats_path: PathBuf,
    pub is_local: bool,
    pub access: PeerAccessState,
    pub in_flight: bool,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub degree_est: usize,
    pub next_due: Instant,
}

impl PeerTarget {
    /// Computes self-clocked adaptive interval after a completed or dropped probe.
    pub fn next_interval(&self, jitter_ms: u64) -> Duration {
        if self.is_local {
            return Duration::from_millis(250); // Zero wire bytes (local RAM seqlock read)
        }
        let base_us: u64 = 500_000;
        let rtt_term_us = (self.srtt_us as u64).saturating_mul(8)
            + (self.rttvar_us as u64).saturating_mul(16);

        let mult = match self.access {
            PeerAccessState::Readable => 1,
            PeerAccessState::Degraded { consecutive_drops } => {
                1u64 << (consecutive_drops.min(4) as u64)
            }
            PeerAccessState::DeniedAtPolicySeq(_) => return Duration::from_secs(3600),
        };

        let ms = ((base_us + rtt_term_us) / 1_000)
            .saturating_mul(mult)
            .saturating_add(jitter_ms);
        Duration::from_millis(ms.clamp(350, 10_000))
    }

    /// Relative `EXT_DEADLINE` hop budget in nanoseconds for `9P2000.aead` relay shedding.
    pub fn deadline_budget_ns(&self) -> u64 {
        let two_rtt_ns = (self.srtt_us.max(15_000) as u64).saturating_mul(2_000);
        two_rtt_ns.clamp(30_000_000, 400_000_000)
    }
}

/// Token-bucket pacer enforcing `<= 0.2%` of observed mesh throughput.
pub struct TelemetryBudget {
    tokens: f64,
    burst_cap: f64,
    refill_bps: f64,
    last_tick: Instant,
    window_bytes_spent: u64,
    window_started: Instant,
    pub measured_probe_bps: u64,
    pub window_quiesced: bool,
}

impl TelemetryBudget {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            tokens: 2_048.0,
            burst_cap: 8_192.0,
            refill_bps: 1_536.0, // Quiet-mesh default: 1.5 KB/s max across all peers
            last_tick: now,
            window_bytes_spent: 0,
            window_started: now,
            measured_probe_bps: 0,
            window_quiesced: false,
        }
    }

    pub fn adapt_to_mesh_rate(&mut self, aggregate_mesh_bps: u64) {
        let budget = (aggregate_mesh_bps as f64) * 0.002; // 0.2% ceiling
        self.refill_bps = budget.clamp(1_536.0, 32_768.0);
    }

    pub fn refill_rate_bps(&self) -> u64 {
        if self.window_quiesced {
            0
        } else {
            self.refill_bps as u64
        }
    }

    pub fn try_spend(&mut self, now: Instant, wire_bytes: usize) -> bool {
        let meter_elapsed = now.duration_since(self.window_started);
        if meter_elapsed >= Duration::from_secs(1) {
            self.measured_probe_bps = ((self.window_bytes_spent as f64)
                / meter_elapsed.as_secs_f64()) as u64;
            self.window_bytes_spent = 0;
            self.window_started = now;
        }

        if self.window_quiesced {
            self.measured_probe_bps = 0;
            return false;
        }

        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        self.tokens = (self.tokens + dt * self.refill_bps).min(self.burst_cap);

        let cost = wire_bytes as f64;
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }

    pub fn record_actual_wire_bytes(&mut self, actual_bytes: usize) {
        self.window_bytes_spent = self.window_bytes_spent.saturating_add(actual_bytes as u64);
    }
}

#[derive(Clone, Debug)]
pub struct CanonicalEdge {
    pub a: NodeId,
    pub b: NodeId,
    pub reporter: NodeId,
    pub conv_id: u32,
    pub a_to_b_bps: u64,
    pub b_to_a_bps: u64,
    pub srtt_us: u32,
    pub rttvar_us: u32,
    pub min_rtt_us: u32,
    pub inflight_bytes: u32,
    pub drop_count: u32,
    pub auth_tier: u8,
    pub active_lanes: u8,
    pub hop_count_est: u16,
    pub feedback_scale_q8: u8,
    pub rbac_shaping: bool,
    pub degraded: bool,
    pub history_bps: VecDeque<u64>,
    pub history_rtt_us: VecDeque<u32>,
    pub last_updated: Instant,
}

impl CanonicalEdge {
    /// Reconstructs all four QoS-class multipliers from the embedded R9MS ring
    /// metrics and window drop delta, then reconciles them with the authoritative
    /// server Anon Q8 anchor. The Anon byte is not used to invent the other values.
    pub fn class_percentages(&self) -> (u8, u8, u8, u8) {
        let m = reconstruct_r9ms_class_multipliers(
            self.srtt_us,
            self.rttvar_us,
            self.min_rtt_us,
            self.a_to_b_bps,
            self.b_to_a_bps,
            self.inflight_bytes,
            self.drop_count,
            None, // Use the previous sample's drop_count when available.
            if self.rbac_shaping { 0x0010 } else { 0 },
            self.feedback_scale_q8,
        );
        (
            FourClassInspectorMultipliers::to_percent(m.base_fp10[0]) as u8,
            FourClassInspectorMultipliers::to_percent(m.base_fp10[1]) as u8,
            FourClassInspectorMultipliers::to_percent(m.base_fp10[2]) as u8,
            FourClassInspectorMultipliers::to_percent(m.base_fp10[3]) as u8,
        )
    }
}

pub struct MeshGraphState {
    pub local_node: NodeId,
    pub peers: BTreeMap<NodeId, PeerTarget>,
    pub edges: BTreeMap<(NodeId, NodeId), CanonicalEdge>,
    pub budget: TelemetryBudget,
    pub latest_policy_seq: u32,
    lfsr: u64,
}

impl MeshGraphState {
    pub fn new(local_node: NodeId, local_alias: String) -> Self {
        let mut peers = BTreeMap::new();
        peers.insert(
            local_node,
            PeerTarget {
                node_id: local_node,
                alias: local_alias,
                stats_path: PathBuf::from("/net/mesh/stats"),
                is_local: true,
                access: PeerAccessState::Readable,
                in_flight: false,
                srtt_us: 0,
                rttvar_us: 0,
                degree_est: 1,
                next_due: Instant::now(),
            },
        );
        Self {
            local_node,
            peers,
            edges: BTreeMap::new(),
            budget: TelemetryBudget::new(),
            latest_policy_seq: 0,
            lfsr: 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next_jitter_ms(&mut self) -> u64 {
        // Minimal xorshift64* for deterministic 0..95 ms anti-synchronization phase jitter
        let mut x = self.lfsr;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.lfsr = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) % 95
    }

    /// Identifies degree-1 leaf peers whose single edge is already observed by our local
    /// node or a higher-degree hub, suppressing redundant reciprocal remote polls.
    fn covered_leaf_peers(&self) -> BTreeSet<NodeId> {
        let mut incident_counts: BTreeMap<NodeId, usize> = BTreeMap::new();
        let mut covered_by_hub: BTreeSet<NodeId> = BTreeSet::new();

        for ((a, b), edge) in &self.edges {
            *incident_counts.entry(*a).or_default() += 1;
            *incident_counts.entry(*b).or_default() += 1;
            if edge.reporter == self.local_node {
                let other = if *a == self.local_node { *b } else { *a };
                covered_by_hub.insert(other);
            }
        }

        covered_by_hub
            .into_iter()
            .filter(|id| incident_counts.get(id).copied().unwrap_or(0) <= 1)
            .collect()
    }

    /// Selects due peers ordered local-first, then highest degree, within the 0.2% token budget.
    pub fn schedule_due_probes(&mut self, now: Instant) -> Vec<(NodeId, PathBuf, u64, bool)> {
        let covered_leaves = self.covered_leaf_peers();
        let policy_seq = self.latest_policy_seq;

        let mut candidates: Vec<NodeId> = self
            .peers
            .values()
            .filter(|p| !p.in_flight && now >= p.next_due)
            .map(|p| p.node_id)
            .collect();

        // Prioritize local node (0 wire cost) and high-degree hubs first
        candidates.sort_by(|lhs, rhs| {
            let pa = &self.peers[lhs];
            let pb = &self.peers[rhs];
            pb.is_local
                .cmp(&pa.is_local)
                .then_with(|| pb.degree_est.cmp(&pa.degree_est))
        });

        let mut batch = Vec::new();
        for id in candidates {
            let Some(peer) = self.peers.get_mut(&id) else { continue };
            if let PeerAccessState::DeniedAtPolicySeq(denied_seq) = peer.access {
                if denied_seq == policy_seq {
                    continue;
                }
                peer.access = PeerAccessState::Readable;
            }
            if !peer.is_local && covered_leaves.contains(&id) {
                // Re-verify leaf structure only once every 8 seconds instead of every cycle
                peer.next_due = now + Duration::from_secs(8);
                continue;
            }

            let est_wire_bytes = if peer.is_local {
                0
            } else {
                // 28B req + Tcompound headers + 28B resp + est edges * 96B
                160 + (peer.degree_est.clamp(1, 32) * MESH_EDGE_LEN)
            };

            if peer.is_local || self.budget.try_spend(now, est_wire_bytes) {
                peer.in_flight = true;
                batch.push((
                    peer.node_id,
                    peer.stats_path.clone(),
                    peer.deadline_budget_ns(),
                    peer.is_local,
                ));
            }
        }
        batch
    }

    /// Ingests a completed non-locking `EXT_OBINARY` read from `reporter`.
    pub fn ingest_probe_result(
        &mut self,
        reporter: NodeId,
        result: io::Result<Vec<u8>>,
        now: Instant,
    ) {
        let jitter = self.next_jitter_ms();
        let mut local_aggregate_bps = 0u64;

        match result {
            Ok(raw_bytes) => {
                let is_local = reporter == self.local_node;
                if !is_local {
                    // Account for 9P2000.aead request + response framing overhead (~148B)
                    self.budget
                        .record_actual_wire_bytes(raw_bytes.len().saturating_add(148));
                }

                let decoded = decode_edge_table(&raw_bytes);
                let mut max_rtt = 0u32;
                let mut max_var = 0u32;

                for rec in &decoded {
                    self.latest_policy_seq = self.latest_policy_seq.max(rec.policy_seq);
                    if is_local {
                        local_aggregate_bps = local_aggregate_bps
                            .saturating_add(rec.rx_bps)
                            .saturating_add(rec.tx_bps);
                        // Update direct RTT metrics on known remote PeerTarget schedules
                        if let Some(remote_peer) = self.peers.get_mut(&rec.peer_node_id) {
                            remote_peer.srtt_us = rec.srtt_us;
                            remote_peer.rttvar_us = rec.rttvar_us;
                        }
                    }
                    max_rtt = max_rtt.max(rec.srtt_us);
                    max_var = max_var.max(rec.rttvar_us);
                    self.upsert_canonical_edge(reporter, rec, now);
                }

                if is_local {
                    self.budget.adapt_to_mesh_rate(local_aggregate_bps);
                }

                if let Some(peer) = self.peers.get_mut(&reporter) {
                    peer.in_flight = false;
                    peer.access = PeerAccessState::Readable;
                    peer.degree_est = decoded.len().max(1);
                    if !peer.is_local && peer.srtt_us == 0 {
                        peer.srtt_us = max_rtt;
                        peer.rttvar_us = max_var;
                    }
                    peer.next_due = now + peer.next_interval(jitter);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                let seq = self.latest_policy_seq;
                if let Some(peer) = self.peers.get_mut(&reporter) {
                    peer.in_flight = false;
                    peer.access = PeerAccessState::DeniedAtPolicySeq(seq);
                }
            }
            Err(_timeout_or_deadline) => {
                if let Some(peer) = self.peers.get_mut(&reporter) {
                    peer.in_flight = false;
                    let drops = match peer.access {
                        PeerAccessState::Degraded { consecutive_drops } => {
                            consecutive_drops.saturating_add(1)
                        }
                        _ => 1,
                    };
                    peer.access = PeerAccessState::Degraded {
                        consecutive_drops: drops,
                    };
                    peer.next_due = now + peer.next_interval(jitter);
                }
            }
        }
    }

    fn upsert_canonical_edge(&mut self, reporter: NodeId, rec: &DecodedEdge, now: Instant) {
        let (a, b, a_to_b, b_to_a) = if reporter <= rec.peer_node_id {
            (reporter, rec.peer_node_id, rec.tx_bps, rec.rx_bps)
        } else {
            (rec.peer_node_id, reporter, rec.rx_bps, rec.tx_bps)
        };

        let total_bps = a_to_b.saturating_add(b_to_a);
        let entry = self.edges.entry((a, b)).or_insert_with(|| CanonicalEdge {
            a,
            b,
            reporter,
            conv_id: rec.conv_id,
            a_to_b_bps: a_to_b,
            b_to_a_bps: b_to_a,
            srtt_us: rec.srtt_us,
            rttvar_us: rec.rttvar_us,
            min_rtt_us: rec.min_rtt_us,
            inflight_bytes: rec.inflight_bytes,
            drop_count: rec.drop_count,
            auth_tier: rec.auth_tier,
            active_lanes: rec.active_lanes,
            hop_count_est: rec.hop_count_est,
            feedback_scale_q8: rec.feedback_scale_q8,
            rbac_shaping: rec.is_rbac_shaping(),
            degraded: rec.is_degraded(),
            history_bps: VecDeque::with_capacity(HISTORY_SAMPLES),
            history_rtt_us: VecDeque::with_capacity(HISTORY_SAMPLES),
            last_updated: now,
        });

        entry.reporter = reporter;
        entry.conv_id = rec.conv_id;
        entry.a_to_b_bps = a_to_b;
        entry.b_to_a_bps = b_to_a;
        entry.srtt_us = rec.srtt_us;
        entry.rttvar_us = rec.rttvar_us;
        entry.min_rtt_us = rec.min_rtt_us;
        entry.inflight_bytes = rec.inflight_bytes;
        entry.drop_count = rec.drop_count;
        entry.auth_tier = rec.auth_tier;
        entry.active_lanes = rec.active_lanes;
        entry.hop_count_est = rec.hop_count_est;
        entry.feedback_scale_q8 = rec.feedback_scale_q8;
        entry.rbac_shaping = rec.is_rbac_shaping();
        entry.degraded = rec.is_degraded();
        entry.last_updated = now;

        if entry.history_bps.len() >= HISTORY_SAMPLES {
            entry.history_bps.pop_front();
        }
        entry.history_bps.push_back(total_bps);

        if entry.history_rtt_us.len() >= HISTORY_SAMPLES {
            entry.history_rtt_us.pop_front();
        }
        entry.history_rtt_us.push_back(rec.srtt_us);
    }
}

/// Executes a single-RTT non-locking `EXT_OBINARY` snapshot read using `r9_gpui::fs_aead`
/// (which emits `Tcompound(Walk -> Open(OREAD|EXT_OBINARY) -> Read(0, 7680) -> Clunk)`
/// stamped with `FrameFlags::SOFT_MOUNT` and `EXT_DEADLINE` for remote mounts).
pub fn execute_nonlocking_stats_probe(
    path: &std::path::Path,
    deadline_budget_ns: u64,
    is_local: bool,
) -> io::Result<Vec<u8>> {
    r9_gpui::fs_aead::read_volatile_obinary(
        path,
        MAX_STATS_READ_BYTES,
        !is_local, // FrameFlags::SOFT_MOUNT on all remote probes
        Some(deadline_budget_ns),
    )
}
```

### 5.6 Incremental Force-Directed Graph Layout (`sys/src/cmd/meshviz/src/layout.rs`)

```rust
// sys/src/cmd/meshviz/src/layout.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use crate::wire::NodeId;

#[derive(Copy, Clone, Debug)]
pub struct NodeCoord {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub pinned: bool,
}

/// Lightweight Fruchterman-Reingold spring-electrical solver keeping the local node
/// anchored near the center (`0.5, 0.5`) and clustering low-RTT neighbors closer together.
pub struct ForceLayout {
    pub coords: BTreeMap<NodeId, NodeCoord>,
}

impl ForceLayout {
    pub fn new() -> Self {
        Self {
            coords: BTreeMap::new(),
        }
    }

    pub fn sync_nodes(&mut self, local_id: NodeId, all_nodes: &[NodeId]) {
        // Reconcile current membership before adding new coordinates so removed
        // peers cannot leave stale quads or solver influence in the next scene.
        let current: BTreeSet<NodeId> = all_nodes.iter().copied().collect();
        self.coords.retain(|id, _| current.contains(id));
        let total = all_nodes.len().max(1) as f32;
        for (idx, id) in all_nodes.iter().enumerate() {
            self.coords.entry(*id).or_insert_with(|| {
                if *id == local_id {
                    NodeCoord {
                        x: 0.5,
                        y: 0.5,
                        vx: 0.0,
                        vy: 0.0,
                        pinned: true,
                    }
                } else {
                    let angle = (idx as f32 / total) * core::f32::consts::TAU;
                    NodeCoord {
                        x: (0.5 + 0.34 * angle.cos()).clamp(0.08, 0.92),
                        y: (0.5 + 0.34 * angle.sin()).clamp(0.10, 0.90),
                        vx: 0.0,
                        vy: 0.0,
                        pinned: false,
                    }
                }
            });
        }
    }

    pub fn step(&mut self, edges: &[(NodeId, NodeId, u32)]) {
        let ids: Vec<NodeId> = self.coords.keys().copied().collect();
        if ids.len() <= 1 {
            return;
        }

        // 1. All-pairs Coulomb repulsion
        let k_rep = 0.0028f32;
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let ci = self.coords[&ids[i]];
                let cj = self.coords[&ids[j]];
                let dx = ci.x - cj.x;
                let dy = ci.y - cj.y;
                let dist_sq = (dx * dx + dy * dy).max(0.0009);
                let dist = dist_sq.sqrt();
                let f = (k_rep / dist_sq).min(0.035);
                let fx = (dx / dist) * f;
                let fy = (dy / dist) * f;

                if let Some(ni) = self.coords.get_mut(&ids[i]) {
                    if !ni.pinned {
                        ni.vx += fx;
                        ni.vy += fy;
                    }
                }
                if let Some(nj) = self.coords.get_mut(&ids[j]) {
                    if !nj.pinned {
                        nj.vx -= fx;
                        nj.vy -= fy;
                    }
                }
            }
        }

        // 2. Hooke spring attraction (ideal rest length stretches gently with log(SRTT))
        for (a, b, srtt_us) in edges {
            let (Some(ca), Some(cb)) = (self.coords.get(a).copied(), self.coords.get(b).copied())
            else {
                continue;
            };
            let dx = cb.x - ca.x;
            let dy = cb.y - ca.y;
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let rtt_ms = (*srtt_us as f32 / 1_000.0).max(0.2);
            let target_len = (0.18 + rtt_ms.ln_1p() * 0.045).clamp(0.18, 0.42);
            let f = (dist - target_len) * 0.08;
            let fx = (dx / dist) * f;
            let fy = (dy / dist) * f;

            if let Some(na) = self.coords.get_mut(a) {
                if !na.pinned {
                    na.vx += fx;
                    na.vy += fy;
                }
            }
            if let Some(nb) = self.coords.get_mut(b) {
                if !nb.pinned {
                    nb.vx -= fx;
                    nb.vy -= fy;
                }
            }
        }

        // 3. Damped integration within padded viewport bounds
        for node in self.coords.values_mut() {
            if node.pinned {
                continue;
            }
            node.vx *= 0.72;
            node.vy *= 0.72;
            node.x = (node.x + node.vx).clamp(0.08, 0.92);
            node.y = (node.y + node.vy).clamp(0.10, 0.90);
        }
    }
}
```

### 5.7 Full-Scene `r9-gpui` \+ `gpui-kit` Graph View & Entry Point (`src/view.rs` & `src/main.rs`)

`meshviz` uses the full-scene contract in `../rio-gpui-full-scene/README.md`:

- `Render::render` builds the current element tree from retained state.
- GPUI **Layout** computes complete canvas/inspector geometry, stacking, clips, and interactive hitboxes on every scheduled frame.
- GPUI **Prepaint** performs text shaping/shared-atlas work and emits the complete ordered `Scene`, including all canvas path/quad primitives and an explicit `Scene.background`.
- `window.paint_*` calls only append primitives; they do not clear, upload, flip, or present.
- Only the production presenter’s **Paint** phase clears the selected complete target, renders/submits the complete scene, and presents it through `R9Window::present_frame`.
- The CPU fallback performs a complete upload and VOP2 copies the complete back buffer on every flip.
- `cx.notify()` and the 100 ms telemetry scheduler only request work; they are not render/vsync clocks.

`ForceLayout` may retain solver state as an optimization, but every scheduled frame recomputes the complete scene. `canvas.size_full()` does not by itself prove a complete redraw: an opaque/root `Scene.background` is mandatory. `gpui-kit` may use damage for scheduling/diagnostics, but not for partial painting, upload, or scanout.

Backend presentation is explicit: Venus uses `Presentation::VenusResource` with one `bind-gpu`; V3D uses native `V3dTarget` with no Venus publication; Mali uses `MaliSlot` only when its production display backend exists, otherwise it fails closed; software uses a complete `SoftwareFrame` upload and full-frame rio/VOP2 presentation. `meshviz` never directly flips or publishes a resource ID.

**All-backend path support is required.** Either introduce a backend-neutral path primitive with stable ordering, effective clipping, Venus/V3D/Mali implementations, and CPU Bézier rasterization, or tessellate edges into primitives already supported by every backend. Prefer the supported-primitive representation for the initial implementation. Until one path lands, `meshviz` is not eligible for CPU/VOP2 or every-backend visual acceptance.

When `EDGE_FLAG_RBAC_SHAPING` (`0x10`) is active (or `feedback_scale_q8 < 255`) while `EDGE_FLAG_DEGRADED` is clear, `render_graph_canvas` draws an outer violet Bézier spline glow (`hsla(0.76, 0.78, 0.60, 0.45)`) beneath the edge stroke so operators see closed-loop RBAC shaping absorbing congestion before deadline drops occur, and `render_inspector` displays all four class multipliers reconstructed from the R9MS ring metrics (`Critical: 100% | Member: 100% | Roads: 75% | Anon: 15%`). Degraded/amber styling takes precedence when shaping and degradation are both active.

```rust
// sys/src/cmd/meshviz/src/view.rs
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, px, App, Bounds, Context, Hsla, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, PathBuilder, Pixels, Point, Render, Size, Styled, Window,
};
use gpui_kit::component::{badge::Badge, button::*, *};

use crate::collector::{
    execute_nonlocking_stats_probe, CanonicalEdge, MeshGraphState, PeerAccessState,
};
use crate::layout::ForceLayout;
use crate::wire::NodeId;

pub struct MeshVizView {
    pub state: MeshGraphState,
    pub layout: ForceLayout,
    pub selected_edge: Option<(NodeId, NodeId)>,
    pub manual_pause: bool,
    pub lane_filter_mask: u8, // 0x07 = Control | Metadata | BulkPage
}

impl MeshVizView {
    pub fn new(state: MeshGraphState, cx: &mut Context<Self>) -> Self {
        // Spawn self-clocked coordinator loop on `R9Dispatcher` (ticks every 100 ms only to check
        // `next_due` timestamps; actual wire probes remain strictly single-flight & token-paced).
        // This telemetry timer is not a render/vsync clock; R9Window and the selected production
        // presenter use the backend's display-release contract.
        cx.spawn(|weak_this, mut async_cx| async move {
            loop {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(100))
                    .await;

                let Ok(due_batch) = weak_this.update(&mut async_cx, |this, _cx| {
                    if this.manual_pause || this.state.budget.window_quiesced {
                        return Vec::new();
                    }
                    this.state.schedule_due_probes(Instant::now())
                }) else {
                    break;
                };

                for (peer_id, path, deadline_ns, is_local) in due_batch {
                    let bg = async_cx.background_executor().clone();
                    let weak_inner = weak_this.clone();
                    let mut inner_cx = async_cx.clone();
                    bg.spawn(async move {
                        let res = execute_nonlocking_stats_probe(&path, deadline_ns, is_local);
                        let _ = weak_inner.update(&mut inner_cx, |this, cx| {
                            this.state.ingest_probe_result(peer_id, res, Instant::now());
                            this.step_layout();
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
        })
        .detach();

        Self {
            state,
            layout: ForceLayout::new(),
            selected_edge: None,
            manual_pause: false,
            lane_filter_mask: 0x07,
        }
    }

    pub fn set_window_quiesced(&mut self, quiesced: bool, cx: &mut Context<Self>) {
        if self.state.budget.window_quiesced != quiesced {
            self.state.budget.window_quiesced = quiesced;
            cx.notify();
        }
    }

    fn step_layout(&mut self) {
        let mut node_set: BTreeSet<NodeId> = self.state.peers.keys().copied().collect();
        let mut spring_edges = Vec::with_capacity(self.state.edges.len());
        for ((a, b), e) in &self.state.edges {
            node_set.insert(*a);
            node_set.insert(*b);
            spring_edges.push((*a, *b, e.srtt_us));
        }
        let all_nodes: Vec<NodeId> = node_set.into_iter().collect();
        self.layout.sync_nodes(self.state.local_node, &all_nodes);
        for _ in 0..4 {
            self.layout.step(&spring_edges);
        }
    }

    fn format_rate(bps: u64) -> String {
        if bps >= 1_000_000_000 {
            format!("{:.2} GB/s", (bps as f64) / 1e9)
        } else if bps >= 1_000_000 {
            format!("{:.2} MB/s", (bps as f64) / 1e6)
        } else if bps >= 1_000 {
            format!("{:.1} KB/s", (bps as f64) / 1e3)
        } else {
            format!("{bps} B/s")
        }
    }

    fn edge_color(edge: &CanonicalEdge, is_selected: bool) -> Hsla {
        let alpha = if is_selected { 1.0 } else { 0.86 };
        if edge.degraded {
            gpui::hsla(0.02, 0.84, 0.56, alpha) // Coral: degraded / deadline drop
        } else if edge.srtt_us > 25_000 || edge.rttvar_us > edge.srtt_us / 2 {
            gpui::hsla(0.11, 0.88, 0.54, alpha) // Amber: elevated RTT or queue jitter
        } else {
            gpui::hsla(0.49, 0.74, 0.45, alpha) // Plan r9 Rio Teal: healthy link
        }
    }

    fn edge_stroke_px(bps: u64, is_selected: bool) -> Pixels {
        let mbps = (bps as f32) / 125_000.0;
        let base = (1.6 + (1.0 + mbps).ln() * 0.7).clamp(1.6, 7.5);
        px(if is_selected { base + 1.5 } else { base })
    }

    fn render_graph_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let coords = self.layout.coords.clone();
        let selected = self.selected_edge;
        let lane_mask = self.lane_filter_mask;
        let edges: Vec<CanonicalEdge> = self
            .state
            .edges
            .values()
            .filter(|e| e.active_lanes == 0 || (e.active_lanes & lane_mask) != 0)
            .cloned()
            .collect();

        canvas(
            move |_bounds, _win, _cx| (coords, edges, selected),
            move |bounds: Bounds<Pixels>, (coords, edges, selected), window: &mut Window, _cx: &mut App| {
                let project = |nx: f32, ny: f32| -> Point<Pixels> {
                    Point::new(
                        bounds.origin.x + bounds.size.width * nx,
                        bounds.origin.y + bounds.size.height * ny,
                    )
                };

                // Paint phase invariant: this closure and the inspector only append
                // primitives. After all primitives exist, the production presenter
                // clears the complete target with Scene.background and renders it.
                // `size_full()` alone does not clear it.
                // 1. Backend-neutral cubic/quadratic path primitives
                for edge in &edges {
                    let (Some(ca), Some(cb)) = (coords.get(&edge.a), coords.get(&edge.b)) else {
                        continue;
                    };
                    let p0 = project(ca.x, ca.y);
                    let p2 = project(cb.x, cb.y);
                    let mid = Point::new((p0.x + p2.x) * 0.5, (p0.y + p2.y) * 0.5 - px(20.0));
                    let is_sel = selected == Some((edge.a, edge.b));
                    let total_bps = edge.a_to_b_bps.saturating_add(edge.b_to_a_bps);
                    let core_stroke = Self::edge_stroke_px(total_bps, is_sel);

                    // Violet outer halo when closed-loop RBAC shaping is actively clamping traffic
                    if edge.rbac_shaping && !edge.degraded {
                        let mut halo_pb = PathBuilder::stroke(core_stroke + px(5.0));
                        halo_pb.move_to(p0);
                        halo_pb.quad_bezier_to(mid, p2);
                        if let Ok(halo_path) = halo_pb.build() {
                            window.paint_path(halo_path, gpui::hsla(0.76, 0.78, 0.60, 0.45));
                        }
                    }

                    let mut pb = PathBuilder::stroke(core_stroke);
                    pb.move_to(p0);
                    pb.quad_bezier_to(mid, p2);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, Self::edge_color(edge, is_sel));
                    }
                }

                // 2. Node anchor pills (`quad.spv`)
                for (_id, coord) in &coords {
                    let center = project(coord.x, coord.y);
                    let dot_bounds = Bounds::new(
                        Point::new(center.x - px(9.0), center.y - px(9.0)),
                        Size {
                            width: px(18.0),
                            height: px(18.0),
                        },
                    );
                    let fill = if coord.pinned {
                        gpui::hsla(0.52, 0.85, 0.62, 1.0)
                    } else {
                        gpui::hsla(0.55, 0.25, 0.82, 0.95)
                    };
                    window.paint_quad(gpui::fill(dot_bounds, fill).corner_radii(px(9.0)));
                }
            },
        )
        .size_full()
        // Plan 9 Button-3 (Right-click) Plumb chord -> opens `/net/mesh/<conv>/stats` in `acme`
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _ev: &MouseDownEvent, _win, _cx| {
                if let Some(key) = this.selected_edge {
                    if let Some(edge) = this.state.edges.get(&key) {
                        let plumb_msg = format!(
                            "meshviz\ntext\n/\n/net/mesh/{}/stats\n",
                            edge.conv_id
                        );
                        let _ = fs::write("/mnt/plumb/send", plumb_msg);
                    }
                }
            }),
        )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .v_flex()
            .w(px(350.0))
            .h_full()
            .p_3()
            .gap_2()
            .child(Badge::new().label(format!(
                "RBAC policy_seq: {}",
                self.state.latest_policy_seq
            )));

        if let Some(sel_key) = self.selected_edge {
            if let Some(sel_edge) = self.state.edges.get(&sel_key) {
                // Reconstruct all four class multipliers from the R9MS ring metrics
                // and drop delta, using the server Anon Q8 value only as an anchor.
                let (c0, c1, c2, c3) = sel_edge.class_percentages();
                panel = panel.child(Badge::new().label(format!(
                    "Critical: {c0}% | Member: {c1}% | Roads: {c2}% | Anon: {c3}% (q8={})",
                    sel_edge.feedback_scale_q8
                )));
            }
        }

        for ((a, b), edge) in &self.state.edges {
            let key = (*a, *b);
            let a_label = self
                .state
                .peers
                .get(a)
                .map(|p| p.alias.clone())
                .unwrap_or_else(|| a.short_hex());
            let b_label = self
                .state
                .peers
                .get(b)
                .map(|p| p.alias.clone())
                .unwrap_or_else(|| b.short_hex());

            let total_bps = edge.a_to_b_bps.saturating_add(edge.b_to_a_bps);
            let shaping_tag = if edge.rbac_shaping {
                format!(" | RBAC q8={}", edge.feedback_scale_q8)
            } else {
                String::new()
            };
            let summary = format!(
                "{a_label} <-> {b_label} | {} | {:.2} ms (±{:.2} ms) | inflight {} B{}",
                Self::format_rate(total_bps),
                (edge.srtt_us as f64) / 1_000.0,
                (edge.rttvar_us as f64) / 1_000.0,
                edge.inflight_bytes,
                shaping_tag
            );

            panel = panel.child(
                Button::new(("edge-row", edge.conv_id as usize))
                    .label(summary)
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        this.selected_edge = Some(key);
                        cx.notify();
                    })),
            );
        }

        // Show count of cached Eperm peers (zero probe traffic sent to them)
        let denied_cnt = self
            .state
            .peers
            .values()
            .filter(|p| matches!(p.access, PeerAccessState::DeniedAtPolicySeq(_)))
            .count();
        if denied_cnt > 0 {
            panel = panel.child(Badge::new().label(format!(
                "{denied_cnt} unauthorized peer(s) negatively cached (0 B/s)"
            )));
        }

        panel
    }
}

impl Render for MeshVizView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status_label = if self.state.budget.window_quiesced {
            "quiesced (0 B/s — unfocused vdesk)".to_string()
        } else if self.manual_pause {
            "paused (0 B/s)".to_string()
        } else {
            format!(
                "telemetry: {} / {} cap (<=0.2%)",
                Self::format_rate(self.state.budget.measured_probe_bps),
                Self::format_rate(self.state.budget.refill_rate_bps()),
            )
        };

        div()
            .v_flex()
            .size_full()
            // Toolbar: scope summary + live anti-congestion meter + lane filters
            .child(
                div()
                    .h_flex()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .items_center()
                            .child("r9 meshviz")
                            .child(Badge::new().label(format!(
                                "{} permitted links",
                                self.state.edges.len()
                            ))),
                    )
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .items_center()
                            .child(Badge::new().label(status_label))
                            .child(
                                Button::new("pause-btn")
                                    .label(if self.manual_pause { "Resume" } else { "Pause" })
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        this.manual_pause = !this.manual_pause;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Split workspace: backend-neutral graph canvas + right edge inspector
            .child(
                div()
                    .h_flex()
                    .flex_1()
                    .size_full()
                    .child(div().flex_1().h_full().child(self.render_graph_canvas(cx)))
                    .child(self.render_inspector(cx)),
            )
    }
}
```

&nbsp;

```rust
// sys/src/cmd/meshviz/src/main.rs
#![forbid(unsafe_code)]

mod collector;
mod layout;
mod view;
mod wire;

use std::fs;
use std::rc::Rc;
use std::time::Instant;

use gpui::{App, Application, WindowOptions};

use crate::collector::{MeshGraphState, PeerAccessState, PeerTarget};
use crate::view::MeshVizView;
use crate::wire::{discover_mounted_peer_endpoints, NodeId};

fn read_local_node_id() -> (NodeId, String) {
    let sysname = fs::read_to_string("/dev/sysname")
        .unwrap_or_else(|_| "local".to_string())
        .trim()
        .to_string();
    let id = fs::read_to_string("/dev/nodeid")
        .ok()
        .and_then(|h| NodeId::from_hex32(&h))
        .unwrap_or(NodeId([0u8; 16]));
    (id, sysname)
}

fn main() {
    let platform = Rc::new(
        r9_gpui::R9Platform::new("meshviz")
            .expect("meshviz requires /dev/draw and /dev/wsys; #G is optional when available"),
    );

    Application::with_platform(platform).run(|cx: &mut App| {
        gpui_kit::init(cx);

        let (local_id, sysname) = read_local_node_id();
        let mut graph_state = MeshGraphState::new(local_id, sysname);

        // Seed discovered peer namespace mounts (`/n/peers/<alias>/net/mesh/stats`)
        let now = Instant::now();
        for (idx, (peer_id, (alias, stats_path))) in
            discover_mounted_peer_endpoints().into_iter().enumerate()
        {
            if peer_id == local_id {
                continue;
            }
            graph_state.peers.insert(
                peer_id,
                PeerTarget {
                    node_id: peer_id,
                    alias,
                    stats_path,
                    is_local: false,
                    access: PeerAccessState::Readable,
                    in_flight: false,
                    srtt_us: 2_000,
                    rttvar_us: 500,
                    degree_est: 2,
                    // Stagger initial startup probes by 120 ms * idx to avoid cold-start burst
                    next_due: now + std::time::Duration::from_millis((idx as u64 + 1) * 120),
                },
            );
        }

        let _ = cx.open_window(WindowOptions::default(), |window, cx| {
            let entity = cx.new(|cx| MeshVizView::new(graph_state, cx));

            // Hook rio `/dev/wsys` visibility / virtual-desktop (`vdesk`) activation changes
            // so telemetry drops strictly to 0 B/s when hidden or on an inactive vdesk.
            let entity_weak = entity.downgrade();
            window
                .observe_window_activation(cx, move |win, cx| {
                    let is_hidden_or_inactive_vdesk = !win.is_window_active();
                    let _ = entity_weak.update(cx, |view, cx| {
                        view.set_window_quiesced(is_hidden_or_inactive_vdesk, cx);
                    });
                })
                .detach();

            entity
        });
    });
}
```

---

## 6\. Explicit Verification & Gate Wiring (`xtask` & `minimega`)

Per your repository verification notes—where adding unit tests to `PORT_TESTS` alone does not wire them into `cargo xtask gate --full`—this plan mandates explicit wiring across three verification tiers:

### 6.1 Unit & Codec Property Tests (`cargo test -p ds -p port`)

1. **`ds::rate_ring::tests`:**
   * Exact sliding throughput math across 15 completed `64 ms` buckets (`1,024,000 B/s` deterministic assertion).
   * Multi-threaded / simulated interleaved seqlock rotation stress ensuring `snapshot()` terminates within `MAX_SEQLOCK_PROBES` with zero torn bucket fields.
   * Idle horizon aging (`rx_bps == 0` once `now_ms` advances `> 1024 ms` past last packet while `total_rx_bytes` remains monotonic).
2. **`port::mesh_stats::tests` (`cargo xtask test-9p`):**
   * Round-trip `encode_conn_stat_le` / `decode_conn_stat_le` (64B) and `encode_mesh_edge_le` / `decode_mesh_edge_le` (96B, including `feedback_scale_q8` at `byte 38` and `EDGE_FLAG_RBAC_SHAPING`).
   * Non-zero `pad0` (`buf[39] != 0`) rejection (`StatDecodeError::NonZeroReservedPad`) while allowing all `0..=255` `feedback_scale_q8` values at `buf[38]`.
   * Sub-record `Tread` buffer truncation check (`read(buf[0..150])` returns `96` bytes, never `150`).
   * Update both `tools/r9term/crates/r9term-proto/src/mux.rs` and userland `r9-9p` codecs to preserve `EXT_OBINARY` (`0x0010`) on `Topen` and `Tcompound`.

### 6.2 Symmetric QEMU Two-Node Gate (`xtask/src/gate.rs` — `x86_64` & `aarch64`)

Explicitly register `gate_mesh_stats_obinary` inside `xtask/src/gate.rs` (`run_full_gate` on both `--arch x86-64` and `--arch aarch64`):

1. Boot two QEMU microVMs (`cpu01` as `larry`, `uid=1001, groups=0x0005` and `cpu02` exporting `/net/mesh` with two active conversations: one owned by `larry` and one restricted to `alice`/`admin`).
2. Stream a `4 MiB` `BulkPage` payload from `cpu01` $\leftrightarrow$ `cpu02` while simultaneously running 500 non-locking `Tcompound(Walk -> Open(OREAD|EXT_OBINARY) -> Read -> Clunk)` reads against `/n/cpu02/net/mesh/stats`.
3. **Pass Criteria:**
   * `cpu01` (`larry`) receives **exact `96 bytes`** (1 `R9MS` record for `larry`'s permitted conversation; `alice`'s conversation is silently omitted with zero `Eperm` leakage).
   * Decoded `rx_bps > 0`, `srtt_us > 0`, `min_rtt_us <= srtt_us`, `feedback_scale_q8 == 255` when uncongested (and `< 255` with `EDGE_FLAG_RBAC_SHAPING` set under induced queueing), and `VolatilityClass::Volatile` (`0x80`) prevents stale reads across consecutive probes.
   * Elevating to `bob` (`GROUP_AUDIT = 0x0008`) returns `192 bytes` (both `R9MS` records).

### 6.3 Multi-Node Anti-Congestion & `meshviz` Quiescence Gate (`gates/meshviz_anticongestion.rs`)

Across the 12-node `minimega` cluster (`term01..02`, `cpu01..06`, `da01`, `fossil01`, `venti01..03`):

1. Launch `meshviz` inside `rio` on `term01` (`larry`) and `cpu04` (`bob`, `audit`).
2. Inject `40 ms` queueing jitter (`tc netem` / `minimega` tap delay variance) on the `cpu01 <-> fossil01` link while saturating it with a Venti `BulkPage` read.
3. **Pass Criteria:**
   * `meshviz`'s self-clocked interval on `fossil01` stretches automatically (`> 1,100 ms`) as `rttvar_us` rises, and measured telemetry wire traffic remains strictly `<= 0.2%` of active link throughput (and `<= 1,536 B/s` when idle).
   * `eve` (`groups=0x0000`) launching `meshviz` records at most **one** initial `Eperm` per unauthorized peer and emits **`0` retries** until `domctl rbac` increments `policy_seq` on `da01`.
   * Switching `vdbar` on `term01` away from `meshviz`'s virtual desktop drops `term01`'s remote `/net/mesh/stats` packet count to **exact `0` packets/sec** within `250 ms`.
4. **Full-scene rendering and presentation gate:**
   * Backbuffer poisoning proves every scheduled frame clears and renders the complete target; idle frames submit nothing.
   * Alternating disjoint updates match a from-scratch oracle, with no stale pixels, partial uploads, `present_damage`, or per-rectangle `show`.
   * Edges, halos, nodes, and inspector text preserve back-to-front order and every clip.
   * Shared atlas uploads contain the expected pixels, and no double presentation or V3D-VA-as-Venus-resource occurs.
   * Presentation uses the backend's release/vsync contract with bounded queues, not the 100 ms telemetry timer.
5. **Lifecycle, backend, and production-evidence gate:**
   * Removing a node removes its quad and solver influence; an empty current graph yields only `Scene.background`, and incremental output matches a newly constructed `ForceLayout` oracle.
   * The selected all-backend path implementation preserves ordering and clipping, including CPU rasterization or supported-primitive tessellation.
   * `meshviz` runs through rio’s production `FullScenePresenter`/`Native.present`, not a private or test-only presenter.
   * P6 adds sustained-load, atlas eviction, reset/fallback/recovery, memory, and p50/p95/p99 measurements; host mocks, packet oracles, QEMU, and physical evidence are reported separately.
   * Exact Venus destination-rectangle pixels are not claimed until the corresponding wire extension and physical evidence exist.

---

## 7\. Phased Execution Checklist & `UNSAFE-AUDIT.md` Impact

* **`UNSAFE-AUDIT.md` Delta:** **`0` new `unsafe` blocks.** Every line across `ds/src/rate_ring.rs`, `port/src/mesh_stats.rs`, `port/src/devmesh.rs`, `port/src/union.rs`, and `sys/src/cmd/meshviz/` compiles under `#![forbid(unsafe_code)]`.

| Step | Files Modified / Created | Milestone Verification |
| :---- | :---- | :---- |
| **1\. Lock-Free Ring** | `ds/src/rate_ring.rs`, `ds/src/lib.rs` | `cargo test -p ds rate_ring` passes on host, `x86_64`, and `aarch64`. |
| **2\. `EXT_OBINARY` Open State** | `port/src/chan.rs`, `port/src/aead_loop.rs`, `port/src/devmnt.rs`, `port/src/exportfs.rs` | `EXT_OBINARY` (`0x0010`) persists onto `Chan.flag` (`OMODE_BINARY`) across `Topen` and `Tcompound`. |
| **3\. `/net/mesh` Stats & RBAC** | `port/src/mesh_stats.rs`, `port/src/devmesh.rs`, `port/src/devip.rs` | Both `cat /net/mesh/0/stats` (text) and `EXT_OBINARY` `/net/mesh/stats` (96B/edge with `byte 38` `feedback_scale_q8`, RBAC-filtered) pass `cargo xtask test-9p`. |
| **4\. Multipath Route Costing** | `port/src/union.rs`, `sys/src/cmd/discover/main.rs` | `UnionMountTable` fails over away from high-`inflight_bytes` / high-`rttvar_us` links prior to 30s beacon timeout. |
| **5\. `cmd/meshviz` GPUI App** | `sys/src/cmd/meshviz/{Cargo.toml,src/*}` | After integrated `rio-gpui-full-scene` P0–P6, `meshviz` builds cleanly against `libstd_r9` \+ `r9-gpui` and renders complete scenes with edges, violet RBAC halos, and class multipliers inside `rio` over the correct backend presentation path. |
| **6\. Full-Gate Wiring** | `xtask/src/gate.rs`, `gates/meshviz_anticongestion.rs` | `cargo xtask gate --full` executes symmetric `x86_64` and `aarch64` two-node telemetry, anti-congestion, lifecycle, and full-scene rendering checks, with physical hardware evidence reported separately. |

&nbsp;
