# Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification

* **File:** `docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md`
* **Status:** Subsystem design reference; authoritative unified execution contract in `mesh-telemetry-implementation-plan.md` (integrated `rio-gpui-full-scene` P0–P6 prerequisites for `meshviz`, with physical hardware gates pending)
* **Companion Specs:** `../r9-rbac-stacked-acl-spec.md`, `../r9-roads-federated-identity-spec.md`, `Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md`, `../rio-gpui-full-scene/README.md`, `.planning/rfc-9p2000-aead.md`
* **Target Workspace:** `requaos/r9` (`ds/`, `port/`, `sys/src/lib/r9-nixcfg/`, `sys/src/cmd/domctl/`, `sys/src/cmd/meshviz/`)
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, `#![forbid(unsafe_code)]` across `ds/`, `port/`, `crypto/`, and `sys/` apps, explicit little-endian wire/policy codecs without raw struct pointer casts, zero wire envelope breaks to `9P2000.aead`, symmetric `x86_64` / `aarch64` verification gates)

---

## 1\. Executive Summary & Architectural Motivation

In traditional operating systems and cloud gateways, access control (RBAC/ACLs) and traffic shaping (QoS/rate limiting) live in disconnected subsystems: firewalls enforce blind IP/socket bandwidth caps that know nothing about multi-user `EXT_CAP_TOKEN` sessions multiplexed over a single connection, while static user quotas either underutilize idle 10–100 GbE VirtIO fabrics or fail to prevent bufferbloat when a multi-hop wireless or cellular `r9term` mesh link degrades.

Plan r9 unifies quantitative resource governance directly into its cryptographic authorization and telemetry planes by coupling two existing primitives:

1. **Static Policy Lattice (`R9RBAC01`):** Extends the signed `/n/dom/<dom>/rbac.policy` binary policy with an interned 24-byte `QuotaProfile` table (`SECTION_QUOTA_PROFILES = 0x05`). Quantitative limits (sustained throughput, burst window, metadata IOPS, concurrent `StatefulHandle` slab slots, and QoS shedding class) fold deterministically across the exact same 5-tier role DAG, path `ScopeId` hierarchy, and `roads` federated `provider_slot` ceilings as boolean `PermMask` bits.
2. **Closed-Loop Telemetry Modulation (`RateAccumulatorRing` $\rightarrow$ `GcraMeter`):** At runtime, `exportfs` and intermediate mesh relays read the connection's wait-free `RateAccumulatorRing` snapshot (`srtt_us`, `min_rtt_us`, `rttvar_us`, `inflight_bytes`, `drop_count`) to compute a per-QoS-class fixed-point multiplier ${\alpha }_{c}\in [0.05,2.00]$. Scavenger (`GROUP_ANON`) and external federated (`roads`) bulk workloads automatically step down first when queueing delay rises, keeping `Control` callbacks (`Tlease_revoke`, `Tflush`), interactive `rio`/`acme` `Metadata` walks, and native domain member traffic crisp without packet drops or manual tuning.

### 1.1 Key Design Invariants

* **Zero `9P2000.aead` Envelope Changes:** Enforcement operates strictly through existing `9P2000.aead` mechanisms—`EXT_STREAM_PRIO` (`0x0008`) window replacement advertisements, `EXT_DEADLINE` (`0x0001`) pacing vs. fail-fast `Rerror` shedding, and `StatefulHandle` slab accounting. Note that per RFC §4.5, `EXT_STREAM_PRIO` low 30 bits advertise the **current available byte window** (each advertisement *replaces* the previous window rather than adding to it).
* **Single-Atomic Lock-Free Accounting (`#![forbid(unsafe_code)]`):** Per-principal throughput and IOPS meters use the **Generic Cell Rate Algorithm (GCRA)**, encoding each rate limiter in a single 8-byte `AtomicU64` Theoretical Arrival Time (`tat_ns`) updated via wait-free/lock-free `compare_exchange_weak` with zero `Mutex` or spinlock contention across SMP cores.
* **Zero-Cert-Churn Live Re-Quoting:** Pushing an updated `/n/dom/<dom>/rbac.policy` via `domctl rbac` increments `policy_seq` and fires `QTLEASED` `Tlease_revoke`. Active `CapGrant` entries and open `StatefulHandle` slots lazily re-bind to their new `QuotaProfileId` on the very next 9P packet without dropping transport connections or re-issuing `MeshCert` credentials.

---

## 2\. Quantitative `QuotaProfile` Lattice & `R9RBAC01` Binary Extension

### 2.1 The 5-Tier Quantitative Folding Algebra

Boolean permissions in `R9RBAC01` combine via bitwise union (`|`) and intersection (`&`). Quantitative limits extend `domctl rbac`'s Kahn topological DAG compiler with a parallel bounded lattice $(\mathcal{Q}, \sqcup, \sqcap)$ over `QuotaProfile` tuples:

$$Q = \langle R_{\text{bps}},\ B_{\text{bytes}},\ R_{\text{iops}},\ F_{\text{fids}},\ C_{\text{qos}},\ \text{flags} \rangle$$
where numeric `qos_class` $C_{\text{qos}} \in \{0, 1, 2, 3\}$ orders priority from highest (`0 = Critical`) to lowest (`3 = Scavenger`), so "more permissive" corresponds to **smaller** $C_{\text{qos}}$ and **larger** $(R_{\text{bps}}, B_{\text{bytes}}, R_{\text{iops}}, F_{\text{fids}})$.

| Evaluation Tier | Boolean `PermMask` Rule | Quantitative `QuotaProfile` Lattice Rule | Concrete Operational Semantics |
| :---- | :---- | :---- | :---- |
| **1\. Role DAG `grant` / Multi-Role Union ($Q_A \sqcup Q_B$)** | `mask_a | mask_b` | `max` on `(bps, burst, iops, fids)`; `min` on `qos_class`; OR on `ELASTIC_BORROW` | A principal holding both `dev` (`100 MB/s`) and `stooges` (`25 MB/s`) receives `100 MB/s` and the higher QoS priority class on shared scopes. |
| **2\. Role `narrow` & Ancestor `guardrail` ($Q_A \sqcap Q_G$)** | `mask_a & guardrail_mask` | `min` on `(bps, burst, iops, fids)`; `max` on `qos_class`; AND on `ELASTIC_BORROW` | A narrowed sub-role or sensitive service guardrail (e.g., `/mnt/enroll` or `#G` public inference) clamps maximum rate, burst, and FIDs regardless of broader parent roles. |
| **3\. Nested Path `ScopeId` Resolution** | Longest matching path prefix \+ `guardrailDeny` | Most-specific `ScopeId` profile clamped ($\sqcap$) by all ancestor `guardrail` quotas | Allows `/n/venti` (`Immutable` CAS) to grant `1 GB/s` elastic bulk reads while clamping `/n/acme/submit` writes to `5 MB/s` and `100 IOPS`. |
| **4\. Direct Principal Override (`UserQuota`)** | `(mask | user_allow) & !user_deny` | Replaces Tier 1–3 derived profile, then still clamped ($\sqcap$) by non-overridable `guardrail` | Lets an admin assign `cpu04` or a CI migration service account a dedicated bandwidth profile without minting a new role bit. |
| **5\. Hard Identity Ceiling (`Ceiling(u)` / `roads` Slot)** | `mask & provider_allowed_mask` | $Q_{\text{eff}} = Q_{\text{derived}} \sqcap Q_{\text{provider\_ceiling}}$ | Enforces an absolute quantitative ceiling on `GROUP_ANON` (`Tier 0`) and federated `roads` providers (`Tier 1`) even if a local directory scope is misconfigured. |

### 2.2 QoS Shedding Classes (`QosClass`)

| `qos_class` (`u8`) | Symbolic Name | Typical Principal / Workload Binding | Behavior Under Link Congestion |
| :---- | :---- | :---- | :---- |
| `0` | `Critical` | `Authority` (`da01`, `enroll01`), `Control` lane callbacks (`Tlease_revoke`, `Tflush`, `Trekey`), cluster heartbeats | Never throttled by congestion feedback (${\alpha }_{0}=1.00$ across all regimes). |
| `1` | `MemberInteractive` | Tier-2 native domain members (`MeshCert` matching local `domain_hash`), `rio`/`acme`/`audiomux` streams | Full rate (and up to $2.0\times$ elastic borrow) when healthy; `Metadata` unthrottled; `BulkPage` gently paced (${\alpha }_{1}=0.65$) only under heavy queueing. |
| `2` | `FederatedStandard` | Tier-1 `roads`\-verified principals (`GROUP_ROADS_HIGH`, `GROUP_ROADS_LOW`), background batch jobs | Full rate (and optional $1.5\times$ elastic borrow) when idle; steps down to $0.75\times$ on mild queueing and $0.25\times$ under heavy queueing. |
| `3` | `ScavengerAnon` | Tier-0 unauthenticated `GROUP_ANON` peers, opportunistic Venti mirror prefetchers | Strictly bounded by ceiling; steps down rapidly to $0.15\times$ on mild queueing and $0.05\times$ floor (rejecting new `BulkPage` `Tstream` opens) under heavy queueing. |

### 2.3 Binary `QuotaProfile` Record Layout (`SECTION_QUOTA_PROFILES = 0x05`)

Inside `/n/dom/<dom>/rbac.policy` (protected by the existing 160-byte Ed25519 \+ BLAKE3 `SignedRbacHeader` and monotonic `policy_seq`), section `0x05` stores a packed array of $N\leq 65,535$ deduplicated **24-byte little-endian `QuotaProfileWire` records**:

* **Reserved Well-Known Indices:**
  * `QuotaProfileId(0)` (`QUOTA_UNLIMITED`): `sustained_bps = u64::MAX`, `burst_bytes = u32::MAX`, `max_iops = u32::MAX`, `max_stateful_fids = 65535`, `qos_class = 0`.
  * `QuotaProfileId(1)` (`QUOTA_DEFAULT_ANON`): Conservative Tier-0 fallback (`sustained_bps = 2_097_152` \[2 MiB/s\], `burst_bytes = 262_144` \[256 KiB\], `max_iops = 120`, `max_stateful_fids = 0` \[forces zero-RAM `StatelessCap`\], `qos_class = 3`).

| Byte Offset | Field | Type | Description |
| :---- | :---- | :---- | :---- |
| `0..8` | `sustained_bps` | `u64 LE` | Baseline authorized throughput in bytes/second (`0` \= data I/O denied; `u64::MAX` \= unlimited). |
| `8..12` | `burst_bytes` | `u32 LE` | Maximum burst allowance $\tau_{\text{bytes}}$ in bytes (also bounds maximum `EXT_STREAM_PRIO` window). |
| `12..16` | `max_iops` | `u32 LE` | Sustained metadata / RPC operations per second (`Twalk`, `Topen`, `Tstat`, `Tcreate`, `Twstat`, `Tremove`). |
| `16..18` | `max_stateful_fids` | `u16 LE` | Maximum concurrent `StatefulHandle` slab slots held by this principal (`0` restricts caller to `StatelessCap` only). |
| `18` | `qos_class` | `u8` | Shedding class `0..=3` (`Critical`, `MemberInteractive`, `FederatedStandard`, `ScavengerAnon`). |
| `19` | `flags` | `u8` | Bit `0` (`0x01`): `ELASTIC_BORROW`; Bit `1` (`0x02`): `HARD_REJECT` (never pace, emit `Rerror` immediately); Bit `2` (`0x04`): `DENY_BULK_ON_CONGESTION`; Bits `3..=7`: must be `0`. |
| `20..24` | `reserved` | `[u8; 4]` | Explicit zero padding (`[0, 0, 0, 0]`, verified zero on policy load). |

Each compiled TPHT rule entry in `R9RBAC01` pairs `(perm_mask: u16, quota_id: u16)` inside a single 32-bit `u32` payload word—meaning `RbacPolicy::eval(...)` returns both `PermMask` and `QuotaProfileId` in **zero additional hash lookups** and **zero extra TPHT memory overhead**.

---

## 3\. Closed-Loop Feedback Model (`RateAccumulatorRing` $\rightarrow$ Rate Multiplier)

### 3.1 Congestion Signals Extracted from `RateRingSnapshot`

Every active connection maintains a wait-free `RateAccumulatorRing` (`ds/src/rate_ring.rs`). Without taking any lock, the quota enforcer reads `RateRingSnapshot` (cached per `64 ms` bucket tick in an `AtomicU32` packed word on the connection so high-IOPS dispatch does not even re-sum the 16 ring buckets on every packet) and evaluates three dimensionless fixed-point (`1024 = 1.0x`) indicators:

1. **Queueing Inflation Ratio ($Q_{\text{fp10}}$):** $$Q_{\text{fp10}} = \frac{\max(\text{srtt\_us},\ 125) \times 1024}{\max(\text{min\_rtt\_us},\ 125)}$$ Measures standing queue depth along the path relative to the connection's 16-second windowed propagation baseline (`min_rtt_us`).
2. **Jitter / Variance Ratio ($J_{\text{fp10}}$):** $$J_{\text{fp10}} = \frac{\text{rttvar\_us} \times 1024}{\max(\text{srtt\_us},\ 125)}$$ Detects early wireless media contention or bursty cross-traffic before `srtt_us` fully inflates.
3. **Inflight BDP Utilization & Window Drops ($D$):** Estimates the connection's observed Bandwidth-Delay Product: $$\text{BDP}_{\text{bytes}} = \max\left(\frac{\max(\text{rx\_bps},\ \text{tx\_bps}) \times \max(\text{min\_rtt\_us},\ 250)}{1\,000\,000},\ 16\,384\right)$$ and tracks $\Delta\text{drops}$ (any increment in `drop_count` over the current `960 ms` ring window).

### 3.2 Piecewise Linear Multi-Class Response Curve

Rather than binary on/off step jumps that cause TCP-style sawtooth oscillations, `compute_feedback_multipliers` computes smooth piecewise-linear fixed-point multipliers (`1024 = 1.00x`, range `51..=2048` i.e. `0.05x..=2.00x`) across four regimes:

```
Effective Rate Multiplier (alpha_c)
2.00x ┤        ╭──────────╮  Class 1 (MemberInteractive + ELASTIC_BORROW)
1.50x ┤        │          ╰───╮  Class 2 (FederatedStandard + ELASTIC_BORROW)
1.00x ┼────────┴──────────────┴───────────┬────────────────────────── Class 0 (Critical)
      │                                   ╰─────────╮  Class 1 (0.65x floor)
0.50x ┤                                   ╭─────────╯
0.25x ┤                         ╭─────────┴────────────────────────── Class 2 (0.25x floor)
0.05x ┤               ╭─────────┴──────────────────────────────────── Class 3 (0.05x floor)
      └───────────────┴─────────┴─────────┴──────────────────────────► Queue Ratio (SRTT / min_RTT)
                    1.00x     1.20x     1.60x                     2.20x+
                  [Regime 0] [ Regime 1 ] [      Regime 2 / 3      ]
                   Elastic    Mild Queue       Heavy Congestion
```

* **Regime 0 — Uncongested & Under-BDP ($Q_{\text{fp10}} \le 1177$ \[$1.15\times$\], $J_{\text{fp10}} \le 256$ \[$0.25\times$\], $\Delta\text{drops} = 0$, `inflight_bytes <= BDP`):**
  * Profiles with `ELASTIC_BORROW` set receive ${\alpha }_{1}=2048$ ($2.0\times$) for `MemberInteractive` and ${\alpha }_{2}=1536$ ($1.5\times$) for `FederatedStandard`. Non-elastic profiles receive $1024$ ($1.0\times$).
* **Regime 1 — Healthy Nominal ($1177 < Q_{\text{fp10}} \le 1280$ \[$1.25\times$\], $\Delta\text{drops} = 0$):**
  * Elastic bonus tapers linearly back to $1024$ ($1.0\times$) across all classes.
* **Regime 2 — Mild Queue Build-Up ($1280 < Q_{\text{fp10}} \le 1638$ \[$1.60\times$\] or $J_{\text{fp10}} > 358$ \[$0.35\times$\]):**
  * `Critical` (`0`) and `MemberInteractive` (`1`) hold steady at $1024$ ($1.00\times$).
  * `FederatedStandard` (`2`) interpolates linearly from $1024\rightarrow 768$ ($1.00\times \rightarrow 0.75\times$).
  * `ScavengerAnon` (`3`) interpolates linearly from $1024\rightarrow 154$ ($1.00\times \rightarrow 0.15\times$).
* **Regime 3 — Heavy Queueing or Active Deadline Drops ($Q_{\text{fp10}} > 1638$ \[$1.60\times$\] or $\Delta\text{drops} > 0$):**
  * `Critical` (`0`) holds at $1024$ ($1.00\times$).
  * `MemberInteractive` (`1`) interpolates linearly down to $665$ ($0.65\times$ at $Q\geq 2.20\times$) **only for `BulkPage` data**; `Metadata` IOPS remain at $1.00\times$, avoiding additional RBAC-induced metadata throttling for interactive workloads. This does not by itself guarantee end-to-end UI responsiveness or frame latency, which also depend on application work, full-scene rendering, scheduling, and backend release/vsync behavior.
  * `FederatedStandard` (`2`) interpolates down to $256$ ($0.25\times$).
  * `ScavengerAnon` (`3`) clamps to $51$ ($0.05\times$), and profiles with `DENY_BULK_ON_CONGESTION` reject new `Tstream` bulk opens immediately.

---

## 4\. Lock-Free GCRA Accounting & `ds/src/gcra.rs` Implementation

### 4.1 Why Generic Cell Rate Algorithm (GCRA) Fits `r9`

A classic token bucket requires atomically reading and updating two 64-bit fields (`available_tokens` and `last_refill_ns`), forcing either a spinlock, 128-bit `AtomicU128` (not portable across all `no_std` targets without lock fallbacks), or coarse bit-packing that loses nanosecond precision at 100 Gbps.

GCRA tracks a single monotonic timestamp: **Theoretical Arrival Time (`tat_ns: AtomicU64`)**—the earliest nanosecond timestamp at which the next request would arrive if the principal transmitted at their exact sustained rate. For a charge of $C$ units at effective rate $R_{\text{eff}}$ units/sec and burst tolerance $B$ units:

* Emission increment: $\Delta T = \lfloor C \cdot 10^9 / R_{\text{eff}} \rfloor\text{ ns}$
* Burst window tolerance: $\tau = \lfloor B \cdot 10^9 / R_{\text{eff}} \rfloor\text{ ns}$
* Arrival at $t_{\text{now}}$ is within burst immediately if $\max(\text{TAT}, t_{\text{now}}) + \Delta T - \tau \le t_{\text{now}}$; otherwise the exact required pacing delay is $w = (\max(\text{TAT}, t_{\text{now}}) + \Delta T - \tau) - t_{\text{now}}$.

### 4.2 Complete Source: `ds/src/gcra.rs`

```rust
// ds/src/gcra.rs
#![no_std]
#![forbid(unsafe_code)]

//! Lock-free Generic Cell Rate Algorithm (GCRA) virtual-scheduling meter and
//! piecewise-linear congestion feedback scaler driven by [`RateRingSnapshot`].

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use crate::rate_ring::RateRingSnapshot;

/// Fixed-point unit (`1024 == 1.00x`).
pub const FP10_ONE: u32 = 1024;
/// Minimum feedback floor (`51 / 1024 ~= 0.05x`).
pub const FP10_MIN_FLOOR: u32 = 51;
/// Maximum elastic borrow ceiling (`2048 / 1024 == 2.00x`).
pub const FP10_MAX_ELASTIC: u32 = 2048;

/// Outcome of charging a [`GcraMeter`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RateDecision {
    /// Within sustained + burst envelope; dispatch immediately.
    Allowed,
    /// Slightly above burst envelope, within `max_pace_ns` and caller `EXT_DEADLINE`;
    /// park reply/dispatch timer by `wait_ns` and deduct `wait_ns` from `EXT_DEADLINE`.
    Pace { wait_ns: u64 },
    /// Exceeded burst + pacing tolerance (or `HARD_REJECT` / `SOFT_MOUNT` fail-fast);
    /// TAT is NOT advanced and caller emits `Rerror("rate limit exceeded")`.
    Throttle { retry_after_ns: u64 },
}

/// 8-byte lock-free GCRA rate meter (`#![forbid(unsafe_code)]`).
#[repr(align(8))]
pub struct GcraMeter {
    tat_ns: AtomicU64,
}

impl GcraMeter {
    pub const fn new() -> Self {
        Self {
            tat_ns: AtomicU64::new(0),
        }
    }

    /// Snapshot of current `tat_ns` for idle-eviction clock sweeps (`tat_ns <= now_ns` => idle).
    #[inline]
    pub fn peek_tat_ns(&self) -> u64 {
        self.tat_ns.load(Ordering::Relaxed)
    }

    /// Resets meter state when recycling an evicted principal slot.
    #[inline]
    pub fn reset(&self) {
        self.tat_ns.store(0, Ordering::Release);
    }

    /// Charges `cost` units (bytes or `1` IOP) against `effective_rate_per_sec` and `burst_units`.
    ///
    /// Uses `u128` intermediate math to prevent overflow at multi-gigabyte rates and multi-megabyte
    /// burst sizes while updating state in a single 64-bit CAS loop.
    pub fn charge(
        &self,
        now_ns: u64,
        cost: u64,
        effective_rate_per_sec: u64,
        burst_units: u64,
        max_pace_ns: u64,
    ) -> RateDecision {
        if cost == 0 || effective_rate_per_sec == u64::MAX {
            return RateDecision::Allowed;
        }
        if effective_rate_per_sec == 0 {
            return RateDecision::Throttle {
                retry_after_ns: 1_000_000_000,
            };
        }

        let rate128 = effective_rate_per_sec as u128;
        let inc128 = ((cost as u128) * 1_000_000_000u128) / rate128;
        // Allow a single packet up to `burst_units` without self-blocking on its own `inc_ns`:
        // tau_ns covers `(burst_units.saturating_sub(cost))` beyond the current emission slot,
        // or full `burst_units` when `cost <= burst_units`.
        let tau128 = ((burst_units as u128) * 1_000_000_000u128) / rate128;

        let increment_ns = inc128.min(u64::MAX as u128) as u64;
        let tau_ns = tau128.min(u64::MAX as u128) as u64;

        let mut prev = self.tat_ns.load(Ordering::Relaxed);
        loop {
            let base = prev.max(now_ns);
            let next_tat = base.saturating_add(increment_ns);
            // Subtract `tau_ns` after accounting for a single emission's burst allowance:
            let burst_horizon = tau_ns.max(increment_ns.min(tau_ns));
            let allow_at = base.saturating_sub(burst_horizon.saturating_sub(increment_ns));

            if allow_at > now_ns {
                let wait_ns = allow_at - now_ns;
                if wait_ns > max_pace_ns {
                    return RateDecision::Throttle {
                        retry_after_ns: wait_ns,
                    };
                }
                match self.tat_ns.compare_exchange_weak(
                    prev,
                    next_tat,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return RateDecision::Pace { wait_ns },
                    Err(actual) => prev = actual,
                }
            } else {
                match self.tat_ns.compare_exchange_weak(
                    prev,
                    next_tat,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return RateDecision::Allowed,
                    Err(actual) => prev = actual,
                }
            }
        }
    }
}

/// Precomputed per-QoS-class multipliers (`1024 == 1.0x`) for a single connection tick.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClassFeedbackScales {
    /// Non-elastic base multiplier for `qos_class` `0..=3` in `1024`ths.
    pub base_fp10: [u16; 4],
    /// Elastic-enabled multiplier for `qos_class` `0..=3` in `1024`ths.
    pub elastic_fp10: [u16; 4],
    /// True when Regime 3 heavy congestion or active drops should shed new scavenger bulk streams.
    pub heavy_congestion: bool,
}

impl ClassFeedbackScales {
    pub const fn nominal() -> Self {
        Self {
            base_fp10: [1024, 1024, 1024, 1024],
            elastic_fp10: [1024, 1024, 1024, 1024],
            heavy_congestion: false,
        }
    }

    #[inline]
    pub fn scale_rate(&self, base_rate: u64, qos_class: u8, elastic: bool) -> u64 {
        if base_rate == 0 || base_rate == u64::MAX {
            return base_rate;
        }
        let idx = (qos_class.min(3)) as usize;
        let mult = if elastic {
            self.elastic_fp10[idx] as u128
        } else {
            self.base_fp10[idx] as u128
        };
        let scaled = ((base_rate as u128) * mult) >> 10;
        (scaled.max(1)).min(u64::MAX as u128) as u64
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

/// Derives smooth piecewise-linear feedback multipliers for all four RBAC QoS classes
/// from a non-locking [`RateRingSnapshot`] and recent window drop delta.
pub fn compute_feedback_scales(
    snap: &RateRingSnapshot,
    recent_window_drops: u32,
) -> ClassFeedbackScales {
    // Cold connection with no RTT samples yet: run at nominal 1.0x without blind elastic surge
    if snap.srtt_us == 0 {
        return ClassFeedbackScales::nominal();
    }

    let min_rtt = (snap.min_rtt_us.max(125)) as u64;
    let srtt = (snap.srtt_us.max(125)) as u64;
    let rttvar = snap.rttvar_us as u64;

    let q_fp10 = ((srtt * 1024) / min_rtt) as u32;
    let j_fp10 = ((rttvar * 1024) / srtt) as u32;

    let peak_bps = snap.rx_bytes_per_sec.max(snap.tx_bytes_per_sec);
    let bdp_bytes = ((peak_bps.saturating_mul(min_rtt.max(250))) / 1_000_000).max(16_384);
    let under_bdp = (snap.inflight_bytes as u64) <= bdp_bytes;

    // Regime 3: Heavy queueing (SRTT > 1.60x min_RTT) or active deadline/replay drops in window
    if q_fp10 > 1638 || recent_window_drops > 0 {
        let pos = q_fp10.saturating_sub(1638);
        let span = 614; // Full floor reached at 2.20x min_RTT (1638 + 614 = 2252)
        let c1 = if recent_window_drops > 0 {
            665
        } else {
            lerp_down_u16(1024, 665, pos, span)
        };
        let c2 = if recent_window_drops > 0 {
            256
        } else {
            lerp_down_u16(768, 256, pos, span)
        };
        let c3 = if recent_window_drops > 0 {
            FP10_MIN_FLOOR as u16
        } else {
            lerp_down_u16(154, FP10_MIN_FLOOR, pos, span)
        };
        let base = [1024, c1, c2, c3];
        return ClassFeedbackScales {
            base_fp10: base,
            elastic_fp10: base,
            heavy_congestion: true,
        };
    }

    // Regime 2: Mild queueing (1.25x < Q <= 1.60x) or elevated jitter (RTTVAR > 0.35 * SRTT)
    if q_fp10 > 1280 || j_fp10 > 358 {
        let pos = if q_fp10 > 1280 {
            q_fp10 - 1280
        } else {
            // Map jitter spike (358..716) proportionally onto mild-queue ramp
            (j_fp10 - 358).min(358)
        };
        let span = 358; // 1280 -> 1638
        let c2 = lerp_down_u16(1024, 768, pos, span);
        let c3 = lerp_down_u16(1024, 154, pos, span);
        let base = [1024, 1024, c2, c3];
        return ClassFeedbackScales {
            base_fp10: base,
            elastic_fp10: base,
            heavy_congestion: false,
        };
    }

    // Regime 0: Uncongested & under BDP (Q <= 1.15x, J <= 0.25x) -> full elastic borrow
    if q_fp10 <= 1177 && j_fp10 <= 256 && under_bdp {
        return ClassFeedbackScales {
            base_fp10: [1024, 1024, 1024, 1024],
            elastic_fp10: [1024, FP10_MAX_ELASTIC as u16, 1536, 1024],
            heavy_congestion: false,
        };
    }

    // Regime 1: Taper zone (1.15x < Q <= 1.25x) -> smooth ramp from elastic back to 1.00x
    let pos = q_fp10.saturating_sub(1177);
    let span = 103; // 1177 -> 1280
    let e1 = if under_bdp {
        lerp_down_u16(FP10_MAX_ELASTIC, 1024, pos, span)
    } else {
        1024
    };
    let e2 = if under_bdp {
        lerp_down_u16(1536, 1024, pos, span)
    } else {
        1024
    };
    ClassFeedbackScales {
        base_fp10: [1024, 1024, 1024, 1024],
        elastic_fp10: [1024, e1, e2, 1024],
        heavy_congestion: false,
    }
}

/// Atomic cache cell attached to each connection so feedback scales recompute at most once
/// per 64 ms ring tick rather than on every packet.
pub struct CachedFeedbackCell {
    last_tick: AtomicU64,
    /// Packed `base_fp10[0..4]` into 64 bits (`u16` per class).
    packed_base: AtomicU64,
    /// Packed `elastic_fp10[0..4]` into 64 bits (`u16` per class).
    packed_elastic: AtomicU64,
    prev_drops: AtomicU32,
    /// Bit 0 = `heavy_congestion`; Bits 8..16 = diagnostic `q8` scale of Class 3 (`255 == 1.0x`).
    diag_flags: AtomicU32,
}

impl CachedFeedbackCell {
    pub const fn new() -> Self {
        let one_packed =
            (1024u64) | (1024u64 << 16) | (1024u64 << 32) | (1024u64 << 48);
        Self {
            last_tick: AtomicU64::new(0),
            packed_base: AtomicU64::new(one_packed),
            packed_elastic: AtomicU64::new(one_packed),
            prev_drops: AtomicU32::new(0),
            diag_flags: AtomicU32::new(255 << 8),
        }
    }

    pub fn load_or_refresh<F>(&self, now_ms: u64, snapshot_fn: F) -> ClassFeedbackScales
    where
        F: FnOnce(u64) -> RateRingSnapshot,
    {
        let tick = now_ms >> crate::rate_ring::BUCKET_SHIFT_MS;
        let observed = self.last_tick.load(Ordering::Acquire);
        if observed != tick
            && self
                .last_tick
                .compare_exchange(observed, tick, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let snap = snapshot_fn(now_ms);
            let old_drops = self.prev_drops.swap(snap.drop_count, Ordering::Relaxed);
            let delta_drops = snap.drop_count.saturating_sub(old_drops);
            let scales = compute_feedback_scales(&snap, delta_drops);

            let pb = (scales.base_fp10[0] as u64)
                | ((scales.base_fp10[1] as u64) << 16)
                | ((scales.base_fp10[2] as u64) << 32)
                | ((scales.base_fp10[3] as u64) << 48);
            let pe = (scales.elastic_fp10[0] as u64)
                | ((scales.elastic_fp10[1] as u64) << 16)
                | ((scales.elastic_fp10[2] as u64) << 32)
                | ((scales.elastic_fp10[3] as u64) << 48);

            self.packed_base.store(pb, Ordering::Release);
            self.packed_elastic.store(pe, Ordering::Release);
            let q8_scavenger = (((scales.base_fp10[3] as u32) * 255) / 1024).min(255);
            let flags = (scales.heavy_congestion as u32) | (q8_scavenger << 8);
            self.diag_flags.store(flags, Ordering::Release);
            return scales;
        }

        let pb = self.packed_base.load(Ordering::Acquire);
        let pe = self.packed_elastic.load(Ordering::Acquire);
        let heavy = (self.diag_flags.load(Ordering::Relaxed) & 1) != 0;
        ClassFeedbackScales {
            base_fp10: [
                (pb & 0xFFFF) as u16,
                ((pb >> 16) & 0xFFFF) as u16,
                ((pb >> 32) & 0xFFFF) as u16,
                ((pb >> 48) & 0xFFFF) as u16,
            ],
            elastic_fp10: [
                (pe & 0xFFFF) as u16,
                ((pe >> 16) & 0xFFFF) as u16,
                ((pe >> 32) & 0xFFFF) as u16,
                ((pe >> 48) & 0xFFFF) as u16,
            ],
            heavy_congestion: heavy,
        }
    }

    /// Returns diagnostic `u8` (`255 == 1.0x`, `13 == 0.05x`) for `/net/mesh/stats` & `meshviz`.
    #[inline]
    pub fn diagnostic_scavenger_scale_q8(&self) -> u8 {
        ((self.diag_flags.load(Ordering::Relaxed) >> 8) & 0xFF) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcra_allows_initial_burst_then_paces_and_throttles() {
        let meter = GcraMeter::new();
        // 1 MiB/s sustained, 64 KiB burst, 20 ms max pace window
        let rate = 1_048_576u64;
        let burst = 65_536u64;
        let max_pace = 20_000_000u64;

        // First 64 KiB burst at t=1.0s passes immediately
        assert_eq!(
            meter.charge(1_000_000_000, 65_536, rate, burst, max_pace),
            RateDecision::Allowed
        );
        // Immediate additional 16 KiB (~15.6 ms emission) falls inside 20 ms pace budget
        match meter.charge(1_000_000_000, 16_384, rate, burst, max_pace) {
            RateDecision::Pace { wait_ns } => assert!(wait_ns > 0 && wait_ns <= max_pace),
            other => panic!("expected Pace, got {other:?}"),
        }
        // Immediate huge 64 KiB spike (~62.5 ms emission beyond paced TAT) exceeds 20 ms -> Throttle
        match meter.charge(1_000_000_000, 65_536, rate, burst, max_pace) {
            RateDecision::Throttle { .. } => {}
            other => panic!("expected Throttle, got {other:?}"),
        }
    }

    #[test]
    fn feedback_curve_protects_critical_and_sheds_scavenger_first() {
        let mut snap = RateRingSnapshot {
            window_ms: 960,
            flags: 0,
            rx_bytes_per_sec: 10_000_000,
            tx_bytes_per_sec: 10_000_000,
            total_rx_bytes: 50_000_000,
            total_tx_bytes: 50_000_000,
            srtt_us: 400,
            rttvar_us: 20,
            min_rtt_us: 390,
            inflight_bytes: 2_048,
            drop_count: 0,
        };

        // Uncongested: MemberInteractive elastic gets 2.0x (2048), Scavenger stays 1.0x (1024)
        let healthy = compute_feedback_scales(&snap, 0);
        assert_eq!(healthy.elastic_fp10[1], 2048);
        assert_eq!(healthy.base_fp10[3], 1024);

        // Mild queueing (SRTT = 585 us == 1.50x of 390 us): Member stays 1.0x, Scavenger drops sharply
        snap.srtt_us = 585;
        let mild = compute_feedback_scales(&snap, 0);
        assert_eq!(mild.base_fp10[0], 1024);
        assert_eq!(mild.base_fp10[1], 1024);
        assert!(mild.base_fp10[2] < 900 && mild.base_fp10[2] >= 768);
        assert!(mild.base_fp10[3] < 400 && mild.base_fp10[3] >= 154);

        // Heavy queueing + drop: Critical stays 1.0x, Member Bulk trims to 0.65x, Scavenger hits 0.05x
        snap.srtt_us = 950;
        let heavy = compute_feedback_scales(&snap, 1);
        assert!(heavy.heavy_congestion);
        assert_eq!(heavy.base_fp10[0], 1024);
        assert_eq!(heavy.base_fp10[1], 665);
        assert_eq!(heavy.base_fp10[2], 256);
        assert_eq!(heavy.base_fp10[3], 51);
    }
}
```

---

## 5\. Kernel Quota Enforcer & `9P2000.aead` Wire Hooks (`port/`)

### 5.1 Bounded, DoS-Safe Principal Meter Table (`port/src/quota_enforcer.rs`)

Because Tier-0 anonymous peers (`GROUP_ANON`) can reconnect from ephemeral X25519 keys, allocating unbounded per-principal heap state would create a memory-exhaustion vector. `PrincipalMeterTable` prevents this through three invariants:

1. **Fixed-Capacity Sharded Array (`#![no_std]`, Zero Runtime Heap Allocation):** Pre-allocates $S=16$ cache-isolated shards of $64$ `MeterSlot` entries (`1,024` active principal-profile meters per `exportfs` instance, \~48 KiB total static RAM).
2. **Tier-0 Anonymous Aggregation Bucket:** Individual unauthenticated `GROUP_ANON` connections share a small set of connection-hash-sharded anonymous buckets (`principal_key = ANON_BUCKET_BASE | (conn_id & 0x1F)`) so a Sybil flood of 50,000 anonymous connections still fits inside 32 meter slots and shares the domain's aggregate anonymous bandwidth ceiling.
3. **Wait-Free Idle Slot Reclamation:** If a shard probe misses, any slot whose `byte_meter.peek_tat_ns() <= now_ns`, `iops_meter.peek_tat_ns() <= now_ns`, and `open_fids == 0` is idle (its GCRA debt is zero) and can be atomically claimed via `owner_key.compare_exchange(...)` without losing enforcement state.

```rust
// port/src/quota_enforcer.rs
#![no_std]
#![forbid(unsafe_code)]

//! Per-principal RBAC quota enforcement, EXT_STREAM_PRIO window replacement calculator,
//! and StatefulHandle slab slot accounting for `exportfs` and `devmesh`.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use ds::gcra::{ClassFeedbackScales, GcraMeter, RateDecision};

pub const QUOTA_PROFILE_WIRE_LEN: usize = 24;

pub const QUOTA_FLAG_ELASTIC_BORROW: u8          = 1 << 0;
pub const QUOTA_FLAG_HARD_REJECT: u8             = 1 << 1;
pub const QUOTA_FLAG_DENY_BULK_ON_CONGESTION: u8 = 1 << 2;
pub const QUOTA_KNOWN_FLAGS: u8                  = 0x07;

/// Maximum server-side microburst pacing delay (`25 ms`) before shedding with `Rerror`.
pub const MAX_SERVER_PACE_NS: u64 = 25_000_000;
/// Minimum `EXT_STREAM_PRIO` replacement window (`4 KiB`, 1 page) for active streams.
pub const MIN_STREAM_WINDOW_BYTES: u32 = 4_096;
/// 30-bit wire ceiling of `EXT_STREAM_PRIO` window field (`(1 << 30) - 1`).
pub const MAX_EXT_STREAM_WINDOW_BYTES: u32 = (1u32 << 30) - 1;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct QuotaProfile {
    pub sustained_bps: u64,
    pub burst_bytes: u32,
    pub max_iops: u32,
    pub max_stateful_fids: u16,
    pub qos_class: u8,
    pub flags: u8,
}

impl QuotaProfile {
    pub const UNLIMITED: Self = Self {
        sustained_bps: u64::MAX,
        burst_bytes: MAX_EXT_STREAM_WINDOW_BYTES,
        burst_bytes_pad_check: (),
        max_iops: u32::MAX,
        max_stateful_fids: u16::MAX,
        qos_class: 0,
        flags: 0,
    }
    .strip_helper();

    const fn strip_helper(self) -> Self {
        self
    }

    pub const fn unlimited() -> Self {
        Self {
            sustained_bps: u64::MAX,
            burst_bytes: MAX_EXT_STREAM_WINDOW_BYTES,
            max_iops: u32::MAX,
            max_stateful_fids: u16::MAX,
            qos_class: 0,
            flags: 0,
        }
    }

    pub const fn default_anon() -> Self {
        Self {
            sustained_bps: 2_097_152, // 2 MiB/s
            burst_bytes: 262_144,     // 256 KiB
            max_iops: 120,
            max_stateful_fids: 0,     // Forces zero-RAM StatelessCap only
            qos_class: 3,
            flags: QUOTA_FLAG_DENY_BULK_ON_CONGESTION,
        }
    }

    #[inline]
    pub const fn is_elastic(&self) -> bool {
        (self.flags & QUOTA_FLAG_ELASTIC_BORROW) != 0
    }

    #[inline]
    pub const fn is_hard_reject(&self) -> bool {
        (self.flags & QUOTA_FLAG_HARD_REJECT) != 0
    }

    #[inline]
    pub const fn deny_bulk_on_congestion(&self) -> bool {
        (self.flags & QUOTA_FLAG_DENY_BULK_ON_CONGESTION) != 0
    }

    /// Lattice Join (`grant` / multi-role union): most permissive component-wise.
    pub fn join(self, other: Self) -> Self {
        Self {
            sustained_bps: self.sustained_bps.max(other.sustained_bps),
            burst_bytes: self.burst_bytes.max(other.burst_bytes),
            max_iops: self.max_iops.max(other.max_iops),
            max_stateful_fids: self.max_stateful_fids.max(other.max_stateful_fids),
            qos_class: self.qos_class.min(other.qos_class),
            flags: (self.flags | other.flags) & QUOTA_KNOWN_FLAGS,
        }
    }

    /// Lattice Meet (`narrow` / `guardrail` / `roads` provider ceiling): least permissive.
    pub fn meet(self, ceiling: Self) -> Self {
        let elastic = (self.flags & ceiling.flags) & QUOTA_FLAG_ELASTIC_BORROW;
        let strict_flags =
            (self.flags | ceiling.flags) & (QUOTA_FLAG_HARD_REJECT | QUOTA_FLAG_DENY_BULK_ON_CONGESTION);
        Self {
            sustained_bps: self.sustained_bps.min(ceiling.sustained_bps),
            burst_bytes: self.burst_bytes.min(ceiling.burst_bytes),
            max_iops: self.max_iops.min(ceiling.max_iops),
            max_stateful_fids: self.max_stateful_fids.min(ceiling.max_stateful_fids),
            qos_class: self.qos_class.max(ceiling.qos_class),
            flags: elastic | strict_flags,
        }
    }

    /// Bounds-checked 24-byte little-endian decoder for `R9RBAC01` `SECTION_QUOTA_PROFILES`.
    pub fn decode_le(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() < QUOTA_PROFILE_WIRE_LEN {
            return Err("quota profile record truncated");
        }
        if buf[20..24] != [0, 0, 0, 0] {
            return Err("non-zero reserved bytes in QuotaProfile");
        }
        let qos_class = buf[18];
        if qos_class > 3 {
            return Err("invalid qos_class > 3 in QuotaProfile");
        }
        let flags = buf[19];
        if (flags & !QUOTA_KNOWN_FLAGS) != 0 {
            return Err("unknown flags bit in QuotaProfile");
        }
        Ok(Self {
            sustained_bps: u64::from_le_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]),
            burst_bytes: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            max_iops: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            max_stateful_fids: u16::from_le_bytes([buf[16], buf[17]]),
            qos_class,
            flags,
        })
    }

    pub fn encode_le(&self, out: &mut [u8; QUOTA_PROFILE_WIRE_LEN]) {
        out[0..8].copy_from_slice(&self.sustained_bps.to_le_bytes());
        out[8..12].copy_from_slice(&self.burst_bytes.to_le_bytes());
        out[12..16].copy_from_slice(&self.max_iops.to_le_bytes());
        out[16..18].copy_from_slice(&self.max_stateful_fids.to_le_bytes());
        out[18] = self.qos_class;
        out[19] = self.flags & QUOTA_KNOWN_FLAGS;
        out[20..24].copy_from_slice(&[0, 0, 0, 0]);
    }
}

/// Classification of an incoming `9P2000.aead` opcode for quota charging.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RequestChargeKind {
    /// Exempt control/cleanup operations (`Tversion`, `Tflush`, `Tclunk`, `Rlease_ack`, `Trekey`).
    /// Never throttled so clients can always release FIDs, abort requests, and rotate keys!
    ExemptControl,
    /// Metadata / namespace mutation (`Twalk`, `Topen`, `Tcreate`, `Tstat`, `Twstat`, `Tremove`).
    MetadataIop { mints_stateful_fid: bool },
    /// Data payload transfer (`Tread`, `Twrite`, `Tstream` data/open).
    DataTransfer { bytes: u32, is_bulk_stream_open: bool },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum EnforcementVerdict {
    Allow {
        /// Packed 32-bit `EXT_STREAM_PRIO` replacement window (`(prio << 30) | window_bytes`).
        stream_prio_tlv: u32,
    },
    Pace {
        wait_ns: u64,
        updated_deadline_ns: Option<u64>,
        stream_prio_tlv: u32,
    },
    Reject {
        reason: &'static str,
    },
}

/// Cache-line-aligned per-principal meter slot (`64 bytes`).
#[repr(align(64))]
pub struct PrincipalMeterSlot {
    /// `0` = free; otherwise `(provider_slot: u16 << 48) | (quota_id: u16 << 32) | principal_uid: u32`.
    owner_key: AtomicU64,
    byte_meter: GcraMeter,
    iops_meter: GcraMeter,
    open_fids: AtomicU32,
    throttle_events: AtomicU32,
    _pad: [u64; 3],
}

impl PrincipalMeterSlot {
    pub const fn new() -> Self {
        Self {
            owner_key: AtomicU64::new(0),
            byte_meter: GcraMeter::new(),
            iops_meter: GcraMeter::new(),
            open_fids: AtomicU32::new(0),
            throttle_events: AtomicU32::new(0),
            _pad: [0; 3],
        }
    }

    #[inline]
    pub fn try_acquire_fid(&self, limit: u16) -> bool {
        if limit == u16::MAX {
            return true;
        }
        if limit == 0 {
            return false;
        }
        let max32 = limit as u32;
        self.open_fids
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                if cur < max32 {
                    Some(cur + 1)
                } else {
                    None
                }
            })
            .is_ok()
    }

    #[inline]
    pub fn release_fid(&self) {
        let _ = self
            .open_fids
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(1))
            });
    }
}

/// Computes the `EXT_STREAM_PRIO` (`0x0008`) 32-bit packed value (`(tier << 30) | replacement_window`).
/// Per RFC §4.5, the low 30 bits advertise the *current available byte window* (replacing prior value).
pub fn compute_replacement_stream_prio(
    profile: &QuotaProfile,
    scales: &ClassFeedbackScales,
    srtt_us: u32,
    priority_tier: u8, // 0 = Control, 1 = Metadata, 2 = Bulk
    principal_inflight_bytes: u32,
) -> u32 {
    let tier_bits = ((priority_tier.min(2)) as u32) << 30;
    if profile.sustained_bps == u64::MAX {
        let win = profile.burst_bytes.min(MAX_EXT_STREAM_WINDOW_BYTES);
        return tier_bits | win;
    }

    let eff_bps = scales.scale_rate(profile.sustained_bps, profile.qos_class, profile.is_elastic());
    // Target window = max(2 * SRTT, 20 ms) * eff_bps, clamped to [4 KiB, profile.burst_bytes]
    let horizon_us = (srtt_us.saturating_mul(2)).max(20_000) as u128;
    let bdp_window = (((eff_bps as u128) * horizon_us) / 1_000_000)
        .max(MIN_STREAM_WINDOW_BYTES as u128)
        .min(profile.burst_bytes.max(MIN_STREAM_WINDOW_BYTES) as u128)
        .min(MAX_EXT_STREAM_WINDOW_BYTES as u128) as u32;

    // Subtract unretired bytes so the replacement advertisement smoothly throttles the sender
    let available_window = bdp_window.saturating_sub(principal_inflight_bytes);
    tier_bits | available_window
}

/// Evaluates an incoming `9P2000.aead` request against `profile` modulated by `scales`.
pub fn evaluate_request_quota(
    slot: &PrincipalMeterSlot,
    profile: &QuotaProfile,
    scales: &ClassFeedbackScales,
    kind: RequestChargeKind,
    now_ns: u64,
    srtt_us: u32,
    soft_mount: bool,
    ext_deadline_ns: Option<u64>,
) -> EnforcementVerdict {
    let stream_prio_tlv = compute_replacement_stream_prio(profile, scales, srtt_us, 2, 0);

    // CRITICAL INVARIANT: Never rate-limit Tclunk, Tflush, Rlease_ack, or Trekey!
    if matches!(kind, RequestChargeKind::ExemptControl) {
        return EnforcementVerdict::Allow { stream_prio_tlv };
    }

    // Maximum pace window respects HARD_REJECT, FrameFlags::SOFT_MOUNT, and EXT_DEADLINE
    let max_pace_ns = if profile.is_hard_reject() || soft_mount {
        0
    } else if let Some(rem_ns) = ext_deadline_ns {
        // Leave at least 5 ms of hop budget for local disk/FS execution
        rem_ns.saturating_sub(5_000_000).min(MAX_SERVER_PACE_NS)
    } else {
        MAX_SERVER_PACE_NS
    };

    match kind {
        RequestChargeKind::ExemptControl => EnforcementVerdict::Allow { stream_prio_tlv },

        RequestChargeKind::MetadataIop { mints_stateful_fid } => {
            // Note: MemberInteractive (`qos_class == 1`) Metadata IOPS stay at 1.0x even in Regime 3
            let eff_iops = if profile.qos_class <= 1 {
                profile.max_iops as u64
            } else {
                scales.scale_rate(profile.max_iops as u64, profile.qos_class, false)
            };
            let burst_iops = ((eff_iops / 4).max(8)).min(1_024);

            match slot
                .iops_meter
                .charge(now_ns, 1, eff_iops, burst_iops, max_pace_ns)
            {
                RateDecision::Allowed => {
                    if mints_stateful_fid && !slot.try_acquire_fid(profile.max_stateful_fids) {
                        slot.throttle_events.fetch_add(1, Ordering::Relaxed);
                        return EnforcementVerdict::Reject {
                            reason: "rbac stateful fid quota exceeded",
                        };
                    }
                    EnforcementVerdict::Allow { stream_prio_tlv }
                }
                RateDecision::Pace { wait_ns } => {
                    if mints_stateful_fid && !slot.try_acquire_fid(profile.max_stateful_fids) {
                        slot.throttle_events.fetch_add(1, Ordering::Relaxed);
                        return EnforcementVerdict::Reject {
                            reason: "rbac stateful fid quota exceeded",
                        };
                    }
                    EnforcementVerdict::Pace {
                        wait_ns,
                        updated_deadline_ns: ext_deadline_ns.map(|d| d.saturating_sub(wait_ns)),
                        stream_prio_tlv,
                    }
                }
                RateDecision::Throttle { .. } => {
                    slot.throttle_events.fetch_add(1, Ordering::Relaxed);
                    EnforcementVerdict::Reject {
                        reason: "rbac metadata iops quota exceeded",
                    }
                }
            }
        }

        RequestChargeKind::DataTransfer {
            bytes,
            is_bulk_stream_open,
        } => {
            if is_bulk_stream_open && scales.heavy_congestion && profile.deny_bulk_on_congestion() {
                slot.throttle_events.fetch_add(1, Ordering::Relaxed);
                return EnforcementVerdict::Reject {
                    reason: "link congested: scavenger bulk stream deferred",
                };
            }
            let eff_bps =
                scales.scale_rate(profile.sustained_bps, profile.qos_class, profile.is_elastic());
            match slot.byte_meter.charge(
                now_ns,
                bytes as u64,
                eff_bps,
                profile.burst_bytes as u64,
                max_pace_ns,
            ) {
                RateDecision::Allowed => EnforcementVerdict::Allow { stream_prio_tlv },
                RateDecision::Pace { wait_ns } => EnforcementVerdict::Pace {
                    wait_ns,
                    updated_deadline_ns: ext_deadline_ns.map(|d| d.saturating_sub(wait_ns)),
                    stream_prio_tlv,
                },
                RateDecision::Throttle { .. } => {
                    slot.throttle_events.fetch_add(1, Ordering::Relaxed);
                    EnforcementVerdict::Reject {
                        reason: "rbac throughput quota exceeded",
                    }
                }
            }
        }
    }
}
```

### 5.2 Three Enforcement Points Across `exportfs.rs` & `devmesh.rs`

1. **`exportfs` Pre-Dispatch Hook (`port/src/exportfs.rs`):**
   * Runs immediately after Stage 1 Header MAC verification and `EXT_CAP_TOKEN` \+ `revoked.roar` lookup, **before** staging `UninitializedFrame` DMA buffers on large writes or dispatching `Tread` into `Fossil`/`Venti`/`#G`.
   * **Crucial Cleanup Exemption:** `Tclunk` (`120`), `Tflush` (`108`), `Rlease_ack` (`135`), `Tversion` (`100`), and `Trekey` (`138`) classify as `RequestChargeKind::ExemptControl`. Throttling `Tclunk` or `Tflush` would cause a throttled client to hold *more* slab FIDs and queue slots rather than draining them.
   * For `Tread`, `bytes` is charged against the requested `count` (or reconciled on `Rread` if EOF returns significantly fewer bytes, refunding unused quota via a negative adjustment or charging actual emitted bytes on `Rread` before transmission). Charging small requests up front and reconciling short reads keeps Sybil `Tread(count = 4 MiB)` floods from hitting disk spindles.
   * On `Ropen`, `Rread`, and `Rstream`, `exportfs` attaches `EXT_STREAM_PRIO` (`0x0008`) carrying `stream_prio_tlv` so compliant `9P2000.aead` clients self-clock their outbound `Tstream`/`Twrite` pipeline cleanly without hitting `Rerror` drops.
2. **Live `policy_seq` Re-Binding on `StatefulHandle` Slots (`port/src/fid.rs`):**
   * Each `StatefulHandle` slab slot already stores `validated_policy_seq` (from `../r9-rbac-stacked-acl-spec.md`) to fence demoted permissions without re-issuing certificates. Extending that cached slot metadata by `2 bytes` (`cached_quota_id: u16`) lets every subsequent `Tread`/`Twrite`/`Tstream` skip path re-evaluation until `current_policy_seq != slot.validated_policy_seq`, at which point the handle re-evaluates `(PermMask, QuotaProfileId)` atomically in $O(1)$ TPHT time.
   * When `Tclunk` (`120`) or `Tremove` (`123`) retires a `StatefulHandle`, `exportfs` calls `meter_slot.release_fid()`.
3. **Multi-Hop Mesh Relay Outer-Lane Protection (`port/src/devmesh.rs`):**
   * Intermediate mesh relays forward encrypted packets using the 40-byte cleartext `MeshRouteHeader` (`src_node`, `dst_node`, `lane`) and cannot inspect inner `EXT_CAP_TOKEN` payloads.
   * However, each relay holds `/n/dom/<dom>/peers/<src_node_hex>.cert` (identifying whether `src_node` is a trusted domain `NODE`, a gateway, or an unverified edge peer) and maintains a `RateAccumulatorRing` \+ `CachedFeedbackCell` on every egress link.
   * Relays run an outer per-`(src_node, lane)` `GcraMeter` on `MeshLane::BulkPage` (`lane == 2`): when the egress link's `CachedFeedbackCell` enters `heavy_congestion`, `MeshLane::Control` (`lane == 0`) and `MeshLane::Metadata` (`lane == 1`) pass unimpeded while `BulkPage` relay forwarding is shaped by `scales.base_fp10`, deducting any local queue wait from `EXT_DEADLINE` if proxying or dropping expired frames cleanly.

---

## 6\. Declarative Configuration (`r9-nixcfg`) & `domctl rbac` Tooling

### 6.1 Declarative `/cfg/r9/rbac.nix` Schema

`sys/src/lib/r9-nixcfg/` adds first-class `quotas` profiles, per-role/per-scope bindings, and `federation.providers.<name>.ceilingQuota` attributes. Human-readable units (`"50M"`, `"1G"`, `"256K"`) compile deterministically to exact binary byte counts:

```nix
# /cfg/r9/rbac.nix — Declarative RBAC + Feedback-Driven Rate Quotas
{ config, lib, ... }:
{
  rbac = {
    policySeq = 42;

    # Named reusable QuotaProfiles (interned into R9RBAC01 SECTION_QUOTA_PROFILES)
    quotaProfiles = {
      memberInteractive = {
        sustainedBps = "250M";
        burstBytes   = "16M";
        maxIops      = 5000;
        maxFids      = 2048;
        qosClass     = "member";     # qos_class = 1
        elastic      = true;         # Up to 500 MB/s when link SRTT <= 1.15x min_RTT
      };

      gpuInferencePublic = {
        sustainedBps = "20M";
        burstBytes   = "2M";
        maxIops      = 200;
        maxFids      = 32;
        qosClass     = "federated";  # qos_class = 2
        elastic      = false;
        hardReject   = true;         # Fail fast rather than queueing behind #G Venus
      };

      anonPublicRead = {
        sustainedBps         = "2M";
        burstBytes           = "256K";
        maxIops              = 120;
        maxFids              = 0;    # StatelessCap QTIMMUTABLE only (zero slab RAM)
        qosClass             = "scavenger"; # qos_class = 3
        denyBulkOnCongestion = true;
      };
    };

    roles = {
      dev = {
        allow = [ "walk" "read" "write" "create" "exec" "stat" ];
        quota = "memberInteractive";
      };

      publicGuest = {
        allow = [ "walk" "read" "stat" ];
        quota = "anonPublicRead";
      };
    };

    # Path-scoped guardrail overrides
    scopes = {
      "/dev/gpu" = {
        guardrailQuota = "gpuInferencePublic";
      };
      # This profile is for public inference only. Do not apply its HARD_REJECT
      # behavior to GPUI rendering, presentation, or display release. Define a
      # separate UI rendering class before sharing this endpoint with meshviz.
      # Any rendering quota failure must leave the retained scene authoritative
      # and retry/fall back with a complete frame, never a partial scanout.
      "/n/venti" = {
        # High-throughput immutable CAS streaming for verified roles
        roleQuotas.dev = {
          sustainedBps = "1G";
          burstBytes   = "64M";
          maxIops      = 10000;
          maxFids      = 256;
          qosClass     = "member";
          elastic      = true;
        };
      };
    };

    # Tier-1 `roads` Federation Provider Hard Ceilings
    federation.providers."north.roads.r9" = {
      slot         = 1;
      allowedRoles = [ "publicGuest" ];
      ceilingQuota = {
        sustainedBps         = "25M";
        burstBytes           = "4M";
        maxIops              = 600;
        maxFids              = 128;
        qosClass             = "federated";
        elastic              = true;
        denyBulkOnCongestion = true;
      };
    };
  };
}
```

&nbsp;

### 6.2 `domctl rbac` Rowan-CST Live Administration Verbs

Using `rnix`/`rowan` lossless CST surgery, `sys/src/cmd/domctl/` mutates `/cfg/r9/rbac.nix` without stripping operator comments, compiles and Ed25519-signs `/n/dom/<dom>/rbac.policy` (incrementing `policy_seq`), and triggers instant mesh-wide `QTLEASED` `Tlease_revoke` hot-reload:

```rc
# 1. Define or update a named QuotaProfile and re-sign rbac.policy
domctl rbac set-quota-profile roadsVetted \
    --bps 40M --burst 4M --iops 800 --fids 256 --qos federated --elastic

# 2. Bind a guardrail quota onto an exported GPU or enrollment scope
domctl rbac scope-quota /dev/gpu --guardrail gpuInferencePublic

# 3. Live-clamp a noisy federated roads provider across all domain gateways in 1 RTT
domctl rbac provider-ceiling north.roads.r9 --bps 5M --iops 150 --fids 32 --deny-bulk-congested

# 4. Inspect effective compiled (PermMask, QuotaProfile) for any principal + path
domctl rbac explain --user roads:1:1042 --path /dev/gpu/0/cmd
# -> perm: WALK|READ|WRITE (0x0007)
# -> quota: sustained=5.0 MiB/s (clamped by provider north.roads.r9), burst=2.0 MiB (clamped by /dev/gpu guardrail),
#           iops=150, max_fids=32, qos=2 (FederatedStandard), flags=HARD_REJECT|DENY_BULK_ON_CONGESTION
```

&nbsp;

---

## 7\. Telemetry & `cmd/meshviz` Integration

To make RBAC congestion feedback directly observable over `9P2000.aead` without adding a second synthetic file or breaking the 96-byte `MeshEdgeStat` (`R9MS`) alignment established in `Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md`:

1. **Telemetry Encoding in `/net/mesh/stats` (`R9MS`):**
   * `state_flags` (`bytes 30..32`) adds `EDGE_FLAG_RBAC_SHAPING = 1 << 4` (set whenever `CachedFeedbackCell` is actively scaling any class below `1.00x` or `throttle_events > 0` in the current window).
   * One byte of `pad0` (`byte 38`, renamed `feedback_scale_q8: u8`, leaving `byte 39` as explicit zero `pad0: u8`) reports `CachedFeedbackCell::diagnostic_scavenger_scale_q8()` (`255 = 1.00x`, `191 = 0.75x`, `38 = 0.15x`, `13 = 0.05x`).
2. **Visual Representation in `sys/src/cmd/meshviz/`:**
   * **Active Shaping Halo (`gpui::hsla` Violet/Amber):** When `EDGE_FLAG_RBAC_SHAPING` is set while `EDGE_FLAG_DEGRADED` is clear, `meshviz` renders a subtle violet outer spline glow (`hsla(0.76, 0.78, 0.60, 0.45)`) indicating that closed-loop RBAC shaping is absorbing congestion cleanly *before* deadline drops occur.
   * **Right Docked Inspector Readout:** Displays the live four-class multipliers (`Critical: 100% | Member: 100% | Roads: 75% | Anon: 15%`) reconstructed from the embedded R9MS ring metrics and window drop delta, cross-checked against the authoritative server Anon Q8 anchor. The Anon byte is not used to invent the other values; see `Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md`.

   Rendering follows `../rio-gpui-full-scene/README.md`: telemetry changes retained application state and requests frames through the existing state-change scheduler, with rapid updates coalesced under a bounded queue. Idle state produces no render or flip. Every scheduled frame runs Layout → Prepaint → Paint, rebuilds the complete visible scene, clears or fully initializes the selected target, renders every primitive in back-to-front order with its clips, and presents exactly one complete target through the production full-scene presenter. Damage remains limited to scheduling, diagnostics, and resource/atlas management; no per-edge repaint, dirty-tile upload, `present_damage`, per-rectangle `show`, partial framebuffer copy, or direct canvas flip is permitted. The halo is created during Prepaint and placed beneath the edge spline, with canvas and primitive clips applied. Degraded/amber styling takes precedence when shaping and degradation are both active, and clearing either condition removes the corresponding primitive from the next complete scene. Inspector text uses the shared presenter glyph atlas and real upload commands, with deferred writes around outstanding readers. “Real time” means a scheduled frame after a state update, subject to actual backend release/vsync—not a flip per telemetry tick or `FRAME_MS = 16` poll.

---

## 8\. Complete Inventory of Required Repository Additions & Edits

* **`UNSAFE-AUDIT.md` Delta:** **`0` new `unsafe` blocks.** Every module below compiles under `#![forbid(unsafe_code)]`.

| Crate / Path | Action | Responsibility |
| :---- | :---- | :---- |
| `ds/src/gcra.rs`, `ds/src/lib.rs` | **New Module** | Lock-free `GcraMeter` (`AtomicU64` TAT), `ClassFeedbackScales` piecewise-linear feedback curve, and `CachedFeedbackCell` (per-64ms-tick atomic cache). |
| `port/src/rbac.rs` | **Extend** | Parse `SECTION_QUOTA_PROFILES` (`0x05`) from `R9RBAC01`, validate 24-byte `QuotaProfile` table, return `(PermMask, QuotaProfileId)` from TPHT `eval(...)`. |
| `port/src/quota_enforcer.rs` | **New Module** | Fixed-capacity sharded `PrincipalMeterTable` (with 32-slot Tier-0 `GROUP_ANON` Sybil aggregation), `StatefulHandle` FID counter, `EXT_STREAM_PRIO` replacement window calculator, and `evaluate_request_quota`. |
| `port/src/fid.rs` | **Extend** | Add `cached_quota_id: u16` alongside `validated_policy_seq` on `StatefulHandle` slab entries; call `release_fid()` on `Tclunk` / `Tremove` / sweep. |
| `port/src/exportfs.rs` | **Extend** | Invoke `evaluate_request_quota` after Stage 1 MAC \+ CRL check; pace small microbursts within `EXT_DEADLINE` or emit fast `Rerror`; attach `EXT_STREAM_PRIO` replacement windows on `Ropen`/`Rread`/`Rstream`. |
| `port/src/devmesh.rs`, `port/src/mesh_stats.rs` | **Extend** | Outer per-`(src_node, BulkPage)` relay fairness meter; expose `EDGE_FLAG_RBAC_SHAPING` \+ `feedback_scale_q8` (`byte 38`) in 96-byte `R9MS` records. |
| `sys/src/lib/r9-nixcfg/` | **Extend** | Evaluate `rbac.quotaProfiles`, `roles.<r>.quota`, `scopes.<s>.guardrailQuota`, and `federation.providers.<p>.ceilingQuota`. |
| `sys/src/cmd/domctl/` | **Extend** | Kahn DAG quantitative `join`/`meet` compiler pass, `SECTION_QUOTA_PROFILES` serializer, and `set-quota-profile` / `scope-quota` / `provider-ceiling` / `explain` CLI subcommands. |
| `sys/src/cmd/meshviz/` | **Extend** | Decode `feedback_scale_q8` and `EDGE_FLAG_RBAC_SHAPING` to render active RBAC congestion-shaping indicators in the inspector and complete-scene canvas, with full-target clears, ordered primitives, and backend-specific presentation at release/vsync. |

---

## 9\. Verification Gates (`xtask` & `minimega`)

To guarantee end-to-end enforcement across both architectures (`--arch x86-64` and `--arch aarch64`), wire the following four test gates explicitly into `cargo xtask test-9p` and `xtask/src/gate.rs` (`run_full_gate`):

1. **`rbac_quota_lattice_join_meet_and_provider_ceiling` (`cargo test -p port -p domctl`):**
   * Verifies multi-role union (`join`), path guardrail clamping (`meet`), and `roads` `provider_slot` hard ceilings—confirming a federated `roads` user cannot exceed `provider.ceilingQuota` even when granted a local high-bandwidth role, and `max_stateful_fids == 0` forces `Rerror("rbac stateful fid quota exceeded")` on mutable `Topen`/`Tcreate` while permitting `EXT_STATELESS_CAP` `Immutable` reads.
2. **`gcra_and_feedback_exempts_clunk_flush_and_rekey` (`cargo test -p ds -p port`):**
   * Saturates a principal's byte and IOPS meters into `RateDecision::Throttle` and asserts that `Tclunk`, `Tflush`, `Rlease_ack`, and `Trekey` still return `EnforcementVerdict::Allow` and cleanly decrement `open_fids`.
3. **`gate_rbac_feedback_sheds_anon_and_roads_before_member` (`xtask/src/gate.rs` — Symmetric QEMU 2-VM Gate):**
   * Runs three concurrent `Tstream` bulk readers over a constrained `20 MiB/s` `virtio-net` link: Persona A (`larry`, Tier-2 `MemberInteractive`), Persona B (`roads:1:1042`, Tier-1 `FederatedStandard`), and Persona C (`GROUP_ANON`, Tier-0 `ScavengerAnon`).
   * Injects `1.8x` RTT queueing delay: verifies `RateAccumulatorRing` drives `CachedFeedbackCell` into Regime 3, clamping `GROUP_ANON` to `~5%` and `roads` to `25%` via `EXT_STREAM_PRIO` replacement windows while `larry`'s `Metadata` `Twalk`/`Tstat` P99 latency stays `< 2.5 ms`.
4. **`gate_rbac_live_policy_seq_requota_without_reconnect` (`xtask/src/gate.rs` & `minimega`):**
   * Starts an active `Tstream` under `policy_seq = 1` (`sustainedBps = "50M"`), pushes a `domctl rbac provider-ceiling --bps 4M` update (`policy_seq = 2`), and verifies via `/net/mesh/stats` (`EXT_OBINARY`) that measured throughput converges to `4 MiB/s ± 10%` within `300 ms` of `Tlease_revoke` with zero socket reconnects.
5. **`gate_meshviz_full_scene_oracle` (`rio` / `r9-gpui`):**
   * Backbuffer poisoning and alternating disjoint updates prove complete-target clears and complete-scene output on every scheduled frame, with no partial uploads or `present_damage`.
   * Edges, halos, nodes, and inspector text preserve back-to-front order and clipping; shared atlas pixels and backend-tagged presentation are correct, with no double flip.
   * Idle frames submit nothing, and presentation uses release/vsync rather than the telemetry scheduler.
   * Exact Venus destination-rectangle pixels are not claimed until the corresponding wire extension and physical evidence exist.
