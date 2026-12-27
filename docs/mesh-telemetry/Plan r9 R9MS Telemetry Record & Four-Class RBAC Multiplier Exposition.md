# Plan r9 `R9MS` Telemetry Record & Four-Class RBAC Multiplier Specification

* **File:** `docs/mesh-telemetry/Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md`
* **Status:** Subsystem wire/UI design reference; authoritative Q8, reconstruction, and execution contract in `mesh-telemetry-implementation-plan.md`
* **Companion Specs:** `Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md`, `Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md`, `../r9-rbac-stacked-acl-spec.md`, `../r9-roads-federated-identity-spec.md`, `../rio-gpui-full-scene/README.md`, `.planning/rfc-9p2000-aead.md`
* **Target Workspace:** `requaos/r9` (`ds/src/gcra.rs`, `port/src/mesh_stats.rs`, `port/src/devmesh.rs`, `sys/src/cmd/meshviz/`)
* **Governed By:** v3.0 Agentic Developer Rules (`#![forbid(unsafe_code)]`, explicit little-endian `EXT_OBINARY` codecs without raw pointer transmutation, `WIRE-COMPACT` unpadded `VolatilityClass::Volatile` reads)

---

## 1\. Purpose & Design Rationale

When an operator or user runs `cmd/meshviz` inside `rio` (or inspects `/net/mesh/stats` over `9P2000.aead` with `EXT_OBINARY`), they need visibility into **both** physical link health (throughput, RTT, jitter, inflight load, deadline drops) and closed-loop **RBAC congestion shaping** across all four Plan r9 trust/QoS classes:

1. **`Critical` (`qos_class = 0`):** Control-plane operations & Domain Authority traffic.
2. **`Member` (`qos_class = 1`):** Tier-2 native domain members & interactive `rio`/`acme` workspaces.
3. **`Roads` (`qos_class = 2`):** Tier-1 federated `roads`\-verified external principals.
4. **`Anon` (`qos_class = 3`):** Tier-0 unauthenticated `GROUP_ANON` peers & scavenger bulk transfers.

### Why `R9MS` Encodes One Summary Byte \+ Full Raw Ring Metrics (Instead of 8+ Multiplier Bytes)

Each `R9MS` edge record is strictly sized to **96 bytes** ($1.5 \times 64\text{-byte}$ CPU cache lines) so 40+ conversations serialize into a single sub-page `Metadata`\-lane `Rread` packet (`PAGE_ALIGNED = 0` under `WIRE-COMPACT`).

Encoding all eight 16-bit fixed-point multipliers (`base_fp10[0..4]` and `elastic_fp10[0..4]`) directly on the wire would consume **16 extra bytes per edge**, breaking the 96-byte cache-line geometry. Instead, `R9MS` uses a **two-tier hybrid exposition**:

1. **Fast-Path Server Summary (`state_flags` bit 4 \+ `byte 38` `feedback_scale_q8`):**
   * `state_flags` (`bytes 30..32`) exposes `EDGE_FLAG_RBAC_SHAPING = 0x0010` (`1 << 4`), an authoritative server-latched boolean indicating whether `CachedFeedbackCell` or `PrincipalMeterSlot` actively shaped/clamped traffic in the current window.
   * `byte 38` (`feedback_scale_q8: u8`) exposes the server's live 8-bit unsigned normalized Class-3 (`ScavengerAnon`) multiplier (`255 == 1.00x`, `13 == 0.05x`), while keeping `byte 39` (`pad0: u8`) strictly `0x00` for bounds-checked alignment verification.
   * **Why Class 3 (`Anon`) is the summary anchor:** Because the feedback curve sheds load monotonically in reverse trust order (${\alpha }_{3}\leq {\alpha }_{2}\leq {\alpha }_{1}\leq {\alpha }_{0}$), `Anon` (`qos_class = 3`) is **always the earliest and steepest responder** to nascent queue build-up. Whenever *any* class is being scaled below `1.00x`, `feedback_scale_q8 < 255`. This allows `meshviz`'s scheduled full-scene canvas pass to decide whether to paint the violet RBAC-shaping spline halo with a single byte comparison (`edge.is_rbac_shaping()`) across hundreds of edges.
2. **Exact Four-Class Inspector Reconstruction (From Embedded `R9MS` Ring Fields \+ Window Drop Delta):**
   * Bytes `32..92` of the exact same `R9MS` record already carry every input consumed by `ds::gcra::compute_feedback_scales`: `srtt_us`, `rttvar_us`, `min_rtt_us`, `rx_bps`, `tx_bps`, `inflight_bytes`, and `drop_count`.
   * When an operator clicks or hovers an edge in `meshviz` (or runs a CLI decoder), the client evaluates the shared pure-\#\!\[no\_std\] `ds::gcra::compute_feedback_scales(&edge.ring, delta_drops)` function—and cross-checks against the authoritative server `feedback_scale_q8` anchor—to recover both the **non-elastic base multipliers** and **elastic-borrow multipliers** for all four classes with **zero extra wire bytes** and **zero extra 9P probes**.

---

## 2\. Normative 96-Byte `R9MS` Binary Layout

Opened via `Topen(OREAD)` with `EXT_OBINARY` (`0x0010`) on `/net/mesh/stats` (advertised with `EXT_QID_VOLATILITY = VolatilityClass::Volatile` \[`0x80`\], `granted_mode = 0`, unpadded on `MeshLane::Metadata`). All multi-byte integers are little-endian (`LE`).

```
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     magic = *b"R9MS" (4B)                     | 0..4
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                         conv_id (u32)                         | 4..8
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                                                               |
+                     peer_node_id (16 Bytes)                   + 8..24
|            BLAKE3_128("r9 mesh node id" || peer_pub)          |
+                                                               +
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                        owner_uid (u32)                        | 24..28
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
| auth_tier(u8) |active_lanes   |       state_flags (u16)       | 28..32
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                        window_ms (u32)                        | 32..36
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|      hop_count_est (u16)      |fb_scale_q8(u8)|  pad0 = 0x00  | 36..40  <-- Byte 38 & 39
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                         rx_bps (u64)                          | 40..48
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                         tx_bps (u64)                          | 48..56
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     total_rx_bytes (u64)                      | 56..64
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     total_tx_bytes (u64)                      | 64..72
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                         srtt_us (u32)                         | 72..76
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                        rttvar_us (u32)                        | 76..80
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                       min_rtt_us (u32)                        | 80..84
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     inflight_bytes (u32)                      | 84..88
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                       drop_count (u32)                        | 88..92
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                       policy_seq (u32)                        | 92..96
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

### 2.1 Field-by-Field Wire Contract Relevant to Class Multipliers

| Offset | Field | Wire Type | Normative Encoding & Validation Rules |
| :---- | :---- | :---- | :---- |
| `0..4` | `magic` | `[u8; 4]` | Must equal `*b"R9MS"` (`[0x52, 0x39, 0x4D, 0x53]`). |
| `28` | `auth_tier` | `u8` | Connection initiator tier: `0` \= Tier-0 `GROUP_ANON`, `1` \= Tier-1 `roads` Federated, `2` \= Tier-2 Domain Native `MeshCert`. |
| `29` | `active_lanes` | `u8` | Bitmask of active `MeshLane`s: `0x01` `Control`, `0x02` `Metadata`, `0x04` `BulkPage`. |
| `30..32` | `state_flags` | `u16 LE` | `0x0001` `SOFT_MOUNT`, `0x0002` `DEGRADED`, `0x0004` `REKEYING`, `0x0008` `RELAY_HOP`, **`0x0010` `EDGE_FLAG_RBAC_SHAPING`**. |
| `38` | `feedback_scale_q8` | `u8` | Server-latched `Q0.8`\-style normalized Class-3 (`Anon`) multiplier: $\lfloor \frac{\text{base\_fp10}[3] \times 255}{1024} \rfloor \in [13, 255]$. `255` \= `1.00x` uncongested; `< 255` \= active congestion feedback scaling. |
| `39` | `pad0` | `u8` | **MUST** be `0x00` on encode; decoders **MUST** reject records where `buf[39] != 0` with `StatDecodeError::NonZeroReservedPad`. |
| `40..56` | `rx_bps`, `tx_bps` | `2 x u64 LE` | Rolling throughput over `window_ms` (`960 ms` steady-state); used to compute observed link BDP for Regime 0 elastic headroom. |
| `72..84` | `srtt_us`, `rttvar_us`, `min_rtt_us` | `3 x u32 LE` | Jacobson/Karels smoothed RTT, jitter variance, and 16.38s windowed propagation baseline; determine queue ratio $Q$ and jitter ratio $J$. |
| `84..88` | `inflight_bytes` | `u32 LE` | Unacknowledged bytes across lanes; gates Regime 0 elastic borrow (`inflight_bytes <= BDP`). |
| `88..92` | `drop_count` | `u32 LE` | Monotonic counter of `EXT_DEADLINE` expirations \+ replay/MAC drops; a positive delta ($\Delta\text{drops} > 0$) forces Regime 3 heavy congestion floors. |
| `92..96` | `policy_seq` | `u32 LE` | Active `/n/dom/<dom>/rbac.policy` monotonic sequence number governing `QuotaProfile` evaluation on this node. |

### 2.2 Plain-Text `/net/mesh/stats` Parity (Non-`EXT_OBINARY` Readers)

When `/net/mesh/stats` is read without `EXT_OBINARY` (e.g., `cat /net/mesh/stats` from `rc`), each line appends `scale_q8=<0..255>` and `shaping=<0|1>` so shell scripts and diagnostic pipelines observe the exact same signal without binary parsing:

```
0 9f81c204a1b7e0551290cc3144890a1b rx_bps=84210400 tx_bps=12582912 srtt_us=612 rttvar_us=44 min_rtt_us=390 inflight=65536 drops=0 scale_q8=38 shaping=1
```

---

## 3\. Semantics of the Four Inspector Class Multipliers

Each principal/path evaluation in `R9RBAC01` resolves to `(PermMask, QuotaProfileId)`. The `QuotaProfile` carries a `qos_class` (`0..=3`) and an `ELASTIC_BORROW` flag bit (`0x01`). At runtime, `exportfs` multiplies `QuotaProfile.sustained_bps` (and modulates outbound `EXT_STREAM_PRIO` replacement byte windows) by the class's active multiplier ${\alpha }_{c}$.

Let:

* **Queue Inflation Ratio:** $q = \frac{\max(\text{srtt\_us},\ 125)}{\max(\text{min\_rtt\_us},\ 125)}$ (fixed-point $Q_{\text{fp10}} = \lfloor q \times 1024 \rfloor$)
* **Jitter Variance Ratio:** $j = \frac{\text{rttvar\_us}}{\max(\text{srtt\_us},\ 125)}$ (fixed-point $J_{\text{fp10}} = \lfloor j \times 1024 \rfloor$)
* **Observed BDP Headroom:** $\text{under\_bdp} \iff \text{inflight\_bytes} \le \max\left(\frac{\max(\text{rx\_bps}, \text{tx\_bps}) \cdot \max(\text{min\_rtt\_us}, 250)}{10^6},\ 16\,384\right)$

### 3.1 Reference Regime Matrix Across All Four Classes

| Inspector Class | `qos_class` | Mapped Principals & Lanes | Regime 0: Elastic Idle ($q \le 1.15,\ j \le 0.25,\ \text{under\_bdp}$) | Regime 1: Nominal Taper ($1.15<q\leq 1.25,\ \Delta d=0$) | Regime 2: Mild Queueing ($1.25<q\leq 1.60$ or $j>0.35$) | Regime 3: Heavy Congestion ($q>1.60$ or $\Delta d>0$) |
| :---- | :---- | :---- | :---- | :---- | :---- | :---- |
| **`Critical`** | `0` | `Control` lane (`Tflush`, `Trekey`, `Tlease_revoke`), Domain Authority (`da01`, `enroll01`) | **`1.00x`** (`1024/1024`) | **`1.00x`** (`1024/1024`) | **`1.00x`** (`1024/1024`) | **`1.00x`** (`1024/1024`) — Never throttled |
| **`Member`** | `1` | Tier-2 Domain `MeshCert` (`dev`, `members`), interactive `rio` / `acme` / `audiomux` | **`1.00x`** base / **`2.00x`** elastic (`2048/1024`) | **`1.00x`** base / **`2.00x -> 1.00x`** elastic taper | **`1.00x`** (`1024/1024`) | **`1.00x -> 0.65x`** (`665/1024`) on `BulkPage` only; **`1.00x` on `Metadata` IOPS** |
| **`Roads`** | `2` | Tier-1 `roads`\-verified federated peers (`GROUP_ROADS_*`), standard compute batch | **`1.00x`** base / **`1.50x`** elastic (`1536/1024`) | **`1.00x`** base / **`1.50x -> 1.00x`** elastic taper | **`1.00x -> 0.75x`** (`1024 -> 768`, `Q8: 255 -> 191`) | **`0.75x -> 0.25x`** (`768 -> 256`, `Q8: 191 -> 64`) |
| **`Anon`** | `3` | Tier-0 `GROUP_ANON` unauthenticated peers, background Venti scavenger prefetch | **`1.00x`** (`1024/1024`, no elastic borrow) | **`1.00x`** (`1024/1024`, `Q8 = 255`) | **`1.00x -> 0.15x`** (`1024 -> 154`, `Q8: 255 -> 38`) | **`0.15x -> 0.05x`** (`154 -> 51`, `Q8: 38 -> 13`); sheds new `BulkPage` `Tstream` opens |

### 3.2 Two Subtle Asymmetries Preserved in Reconstruction

1. **`Member` (`qos_class = 1`) Metadata Immunity:** Even in Regime 3 heavy congestion where `Member` `BulkPage` transfers step down to `0.65x`, `Member` `Metadata` IOPS (`Twalk`, `Topen`, `Tstat`) remain pinned at **`1.00x`** (`port/src/quota_enforcer.rs`). The `meshviz` inspector explicitly annotates `Member` in Regime 3 as `0.65x bulk (1.00x meta)` so operators know interactive directory walks and `acme` file saves are unthrottled.
2. **Authoritative Server Override Reconciliation:** Between two client polls (e.g., `500 ms` apart), a brief microburst drop ($\Delta\text{drops} > 0$) may have occurred inside a server `64 ms` tick and latched `feedback_scale_q8 = 13` (`0.05x`) on the server's `CachedFeedbackCell` even if `srtt_us` has already partially drained by the instant `Rread` fires. Reconciling the locally computed curve with `edge.feedback_scale_q8` ensures the inspector never under-reports active server clamping.

---

## 4\. Deterministic Client-Side Reconstruction (`#![forbid(unsafe_code)]`)

Both `port/` and `sys/src/cmd/meshviz/` share the exact fixed-point integer math below (zero floating-point drift across `x86_64` and `aarch64`).

```rust
// Shared pure-safe reconstruction logic for `sys/src/cmd/meshviz/src/wire.rs`
// (mirrors `ds::gcra::compute_feedback_scales` + authoritative `feedback_scale_q8` reconciliation)
#![forbid(unsafe_code)]

/// Fixed-point unity (`1024 == 1.00x`).
pub const FP10_ONE: u16 = 1024;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CongestionRegime {
    /// Cold link (`srtt_us == 0`) or nominal (`1.00x` across all classes).
    Nominal,
    /// Regime 0/1: Low queue inflation & under BDP; elastic profiles may burst > 1.00x.
    ElasticHeadroom,
    /// Regime 2: Mild queue build-up or jitter spike; Anon & Roads step down, Member untouched.
    MildQueueing,
    /// Regime 3: Heavy queue inflation or active window drops; Member bulk gently paced, Anon at floor.
    HeavyCongestion,
}

/// Complete four-class inspector readout reconstructed from a single 96-byte `R9MS` record.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FourClassInspectorMultipliers {
    pub regime: CongestionRegime,
    /// Non-elastic base multipliers for `[Critical(0), Member(1), Roads(2), Anon(3)]` in `1024`ths.
    pub base_fp10: [u16; 4],
    /// Elastic-borrow multipliers for `[Critical(0), Member(1), Roads(2), Anon(3)]` in `1024`ths.
    pub elastic_fp10: [u16; 4],
    /// `Member` (`qos_class == 1`) Metadata IOPS multiplier (always `1024 == 1.00x`).
    pub member_metadata_fp10: u16,
    /// Authoritative `byte 38` (`feedback_scale_q8`) received on the wire (`255 == 1.00x`).
    pub wire_feedback_scale_q8: u8,
    /// True when `EDGE_FLAG_RBAC_SHAPING` (`0x0010`) is set or `wire_feedback_scale_q8 < 255`.
    pub server_shaping_active: bool,
}

impl FourClassInspectorMultipliers {
    /// Formats a `1024`-based fixed-point multiplier as hundredths (e.g. `1024 -> (1, 0)` => `"1.00x"`).
    #[inline]
    pub const fn to_hundredths(fp10: u16) -> (u16, u16) {
        let scaled_100 = ((fp10 as u32) * 100 + 512) / 1024;
        ((scaled_100 / 100) as u16, (scaled_100 % 100) as u16)
    }

    /// Formats a `1024`-based fixed-point multiplier as integer percentage (`1024 -> 100%`, `51 -> 5%`).
    #[inline]
    pub const fn to_percent(fp10: u16) -> u16 {
        (((fp10 as u32) * 100 + 512) / 1024) as u16
    }
}

#[inline]
fn lerp_down_u16(start: u32, end: u32, pos: u32, span: u32) -> u16 {
    if pos >= span || span == 0 {
        return end as u16;
    }
    let delta = start.saturating_sub(end);
    (start - ((delta * pos) / span)) as u16
}

/// Reconstructs all four class multipliers from a decoded 96-byte `R9MS` record and the
/// previous sample's `drop_count` for that `(src, dst, conv_id)` edge.
pub fn reconstruct_r9ms_class_multipliers(
    srtt_us: u32,
    rttvar_us: u32,
    min_rtt_us: u32,
    rx_bps: u64,
    tx_bps: u64,
    inflight_bytes: u32,
    drop_count: u32,
    prev_drop_count: Option<u32>,
    state_flags: u16,
    wire_feedback_scale_q8: u8,
) -> FourClassInspectorMultipliers {
    let server_shaping_active = (state_flags & 0x0010) != 0 || wire_feedback_scale_q8 < 255;
    let delta_drops = prev_drop_count
        .map(|prev| drop_count.saturating_sub(prev))
        .unwrap_or(0);

    // 1. Cold link before first RTT sample lands
    if srtt_us == 0 {
        return FourClassInspectorMultipliers {
            regime: CongestionRegime::Nominal,
            base_fp10: [1024, 1024, 1024, 1024],
            elastic_fp10: [1024, 1024, 1024, 1024],
            member_metadata_fp10: 1024,
            wire_feedback_scale_q8,
            server_shaping_active,
        };
    }

    let min_rtt = (min_rtt_us.max(125)) as u64;
    let srtt = (srtt_us.max(125)) as u64;
    let rttvar = rttvar_us as u64;

    let q_fp10 = ((srtt * 1024) / min_rtt) as u32;
    let j_fp10 = ((rttvar * 1024) / srtt) as u32;

    let peak_bps = rx_bps.max(tx_bps);
    let bdp_bytes = ((peak_bps.saturating_mul(min_rtt.max(250))) / 1_000_000).max(16_384);
    let under_bdp = (inflight_bytes as u64) <= bdp_bytes;

    // 2. Evaluate primary curve from raw R9MS ring metrics
    let (mut regime, mut base, mut elastic) = if q_fp10 > 1638 || delta_drops > 0 {
        let pos = q_fp10.saturating_sub(1638);
        let span = 614; // 1.60x -> 2.20x min_RTT
        let c1 = if delta_drops > 0 { 665 } else { lerp_down_u16(1024, 665, pos, span) };
        let c2 = if delta_drops > 0 { 256 } else { lerp_down_u16(768, 256, pos, span) };
        let c3 = if delta_drops > 0 { 51 } else { lerp_down_u16(154, 51, pos, span) };
        let b = [1024, c1, c2, c3];
        (CongestionRegime::HeavyCongestion, b, b)
    } else if q_fp10 > 1280 || j_fp10 > 358 {
        let pos = if q_fp10 > 1280 {
            q_fp10 - 1280
        } else {
            (j_fp10 - 358).min(358)
        };
        let span = 358; // 1.25x -> 1.60x
        let c2 = lerp_down_u16(1024, 768, pos, span);
        let c3 = lerp_down_u16(1024, 154, pos, span);
        let b = [1024, 1024, c2, c3];
        (CongestionRegime::MildQueueing, b, b)
    } else if q_fp10 <= 1177 && j_fp10 <= 256 && under_bdp && !server_shaping_active {
        (
            CongestionRegime::ElasticHeadroom,
            [1024, 1024, 1024, 1024],
            [1024, 2048, 1536, 1024],
        )
    } else {
        let pos = q_fp10.saturating_sub(1177);
        let span = 103; // 1.15x -> 1.25x
        let e1 = if under_bdp && !server_shaping_active {
            lerp_down_u16(2048, 1024, pos, span)
        } else {
            1024
        };
        let e2 = if under_bdp && !server_shaping_active {
            lerp_down_u16(1536, 1024, pos, span)
        } else {
            1024
        };
        let reg = if e1 > 1024 {
            CongestionRegime::ElasticHeadroom
        } else {
            CongestionRegime::Nominal
        };
        (reg, [1024, 1024, 1024, 1024], [1024, e1, e2, 1024])
    };

    // 3. Reconcile with authoritative server `wire_feedback_scale_q8` (`byte 38`):
    // If a sub-poll drop spike latched a stricter Q8 scale on the server's 64 ms tick cell,
    // honor the stricter server clamp so the UI never under-reports active throttling.
    let wire_c3_fp10 = (((wire_feedback_scale_q8 as u32) * 1024 + 127) / 255).clamp(51, 1024) as u16;
    if server_shaping_active && wire_c3_fp10 + 16 < base[3] {
        base[3] = wire_c3_fp10;
        if wire_feedback_scale_q8 < 38 {
            // Server is latched in Regime 3 (< 0.15x on Anon)
            regime = CongestionRegime::HeavyCongestion;
            let t_num = (wire_feedback_scale_q8.saturating_sub(13)) as u32; // 0..25
            base[1] = (665 + (359 * t_num) / 25).min(base[1] as u32) as u16;
            base[2] = (256 + (512 * t_num) / 25).min(base[2] as u32) as u16;
        } else {
            // Server is latched in Regime 2 (38..254 => 0.15x..1.00x on Anon)
            if matches!(regime, CongestionRegime::Nominal | CongestionRegime::ElasticHeadroom) {
                regime = CongestionRegime::MildQueueing;
            }
            let t_num = (wire_feedback_scale_q8.saturating_sub(38)) as u32; // 0..217
            base[2] = (768 + (256 * t_num) / 217).min(base[2] as u32) as u16;
        }
        elastic = base;
    }

    FourClassInspectorMultipliers {
        regime,
        base_fp10: base,
        elastic_fp10: elastic,
        member_metadata_fp10: 1024,
        wire_feedback_scale_q8,
        server_shaping_active,
    }
}
```

---

## 5\. `cmd/meshviz` Visual & Inspector Presentation Contract

Inside `sys/src/cmd/meshviz/src/view.rs`, the decoded `FourClassInspectorMultipliers` drives two synchronized visual elements in `rio`:

### 5.1 Backend-Neutral Full-Scene Graph Canvas

The canvas follows `../rio-gpui-full-scene/README.md`: Layout computes complete graph geometry and clips, Prepaint emits the complete ordered scene and shared-atlas updates, and Paint clears and renders the complete target. It is not a Venus-only or direct-presentation path.

* **Core Spline Color:** Driven by physical link health (Rio Teal `hsla(0.49, 0.74, 0.45, 0.86)` when healthy, Amber on high RTT/jitter, Coral on `EDGE_FLAG_DEGRADED`).
* **Violet Shaping Halo:** Rendered **iff** `multipliers.server_shaping_active && !edge.is_degraded()` (`hsla(0.76, 0.78, 0.60, 0.45)` at `core_stroke + 5.0px`). Gives instant peripheral awareness that closed-loop RBAC shaping is absorbing queue build-up by stepping down `Anon` and `Roads` streams before hard deadline drops occur.

### 5.2 Right-Hand Connection Inspector Card

When an edge is selected, the inspector renders a compact 4-pill matrix plus the wire anchor diagnostic:

```
┌──────────────────────────────────────────────────────────┐
│ RBAC Congestion Feedback       [Regime 2: Mild Queueing] │
│ Wire Anchor: R9MS[38] scale_q8 = 38/255  (policy_seq 42) │
├─────────────┬─────────────┬─────────────┬────────────────┤
│  Critical   │   Member    │    Roads    │      Anon      │
│   1.00x     │   1.00x     │    0.75x    │     0.15x      │
│   (100%)    │ (100% meta) │   (-25%)    │    (-85%)      │
└─────────────┴─────────────┴─────────────┴────────────────┘
```

* When `regime == CongestionRegime::ElasticHeadroom`, `Member` and `Roads` additionally display their available elastic ceiling (`1.00x (2.00x elastic)` and `1.00x (1.50x elastic)`).
* When `regime == CongestionRegime::HeavyCongestion`, `Member` displays `0.65x bulk (1.00x meta)` and `Anon` displays `0.05x (bulk gated)` to reflect `QUOTA_FLAG_DENY_BULK_ON_CONGESTION`.

---

## 6\. Verification Test Cases (`cargo test -p port -p meshviz`)

1. **`r9ms_byte38_roundtrips_all_regimes_with_zero_byte39_pad`:** Encodes `MeshEdgeStat` across `feedback_scale_q8` values `{255, 191, 38, 13}`, asserts `buf.len() == 96`, `buf[38] == expected_q8`, `buf[39] == 0`, and verifies `decode_mesh_edge_le` rejects `buf[39] = 1` with `StatDecodeError::NonZeroReservedPad`.
2. **`r9ms_reconstruct_matches_server_gcra_across_sweep`:** Sweeps `srtt_us` from `390 us` ($1.00\times$) to `1,000 us` ($2.56\times$ of `min_rtt_us = 390 us`) and asserts `reconstruct_r9ms_class_multipliers(...)` produces `base_fp10` and `elastic_fp10` arrays identical within $\pm 1/1024$ to the server's `ds::gcra::compute_feedback_scales(...)`.
3. **`r9ms_reconstruct_honors_stricter_latched_server_q8_on_subpoll_drop`:** Feeds healthy post-drain RTT (`srtt_us = 410, min_rtt_us = 390, delta_drops = 0`) paired with a server-latched `wire_feedback_scale_q8 = 13` and `EDGE_FLAG_RBAC_SHAPING`, verifying that `reconstruct_r9ms_class_multipliers` reconciles into `CongestionRegime::HeavyCongestion` (`Anon = 51`, `Roads = 256`, `Member = 665`, `Critical = 1024`) rather than falsely displaying `1.00x`.
