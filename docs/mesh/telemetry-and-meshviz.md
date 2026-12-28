# Mesh telemetry and meshviz

> **Status:** Current implementation; host-tested telemetry, collector, and rendering with partial aarch64 QEMU evidence.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Rate rings, feedback/GCRA, the `#m` R9CS/R9MS/R9CF namespace, sealed collection, meshviz rendering/quiescence, and their evidence. Route discovery and scoped inference are covered only where they supply authenticated transport identity.

Mesh telemetry exposes authenticated connection measurements without giving every viewer the whole topology. `meshviz` collects only authorized records over sealed, bounded probes and renders the retained graph through the production `r9-gpui` frame path.

Primary sources and evidence:

- [`rate_ring.rs`](../../ds/src/rate_ring.rs) and [`gcra.rs`](../../ds/src/gcra.rs): bounded measurement and shared fixed-point algorithms.
- [`mesh_stats.rs`](../../port/src/mesh_stats.rs) and [`mesh.rs`](../../port/src/mesh.rs): strict codecs and the live `#m` namespace.
- [`quota_enforcer.rs`](../../port/src/quota_enforcer.rs) and [`exportfs.rs`](../../port/src/exportfs.rs): principal meters and deferred admission.
- [`meshviz`](../../sys/src/libstd_r9/examples/meshviz/src/lib.rs): wire decoder, sealed probe, collector, graph, inspector, and application.
- [Frozen telemetry contract](../mesh-telemetry/decisions/telemetry.md), [concurrency contract](../mesh-telemetry/decisions/concurrency.md), [meshviz contract](../mesh-telemetry/decisions/meshviz.md), and [verification ledger](../mesh-telemetry/VERIFICATION.md).

## Data path and evidence status

The arrows below run from authenticated transport measurements to one scheduled presentation. The namespace, sealed probe, collector, and frame pipeline are current code. Live aarch64 evidence reaches an authorized R9MS row; the complete desktop scene is currently host/mock evidence.

```mermaid
flowchart LR
    T[Authenticated mesh transport] --> R[RateAccumulatorRing]
    R --> F[CachedFeedbackCell]
    R --> N[#m mesh namespace]
    F --> N
    Q[PrincipalMeterTable] --> N
    N -->|Volatile R9CS, R9MS, R9CF| P[Sealed compound probe]
    P --> C[Bounded collector]
    C --> G[Retained meshviz graph and inspector]
    G -->|One complete scheduled frame| W[R9Window draw_frame]
```

Security rejects and authenticated congestion events remain separate throughout this path. A MAC/replay/malformed-route flood cannot select congestion floors or manufacture shaping evidence.

## Namespace and authorization

The real mesh device exposes:

| Path | Format | Read behavior |
|---|---|---|
| `/net/mesh/stats` | Sequence of 96-byte `R9MS` records | Binary with `EXT_OBINARY`, or equivalent text rows |
| `/net/mesh/<conv>/stats` | One 64-byte `R9CS0001` record | Binary or text |
| `/net/mesh/feedback` | Sequence of 144-byte `R9CF0001` records | Binary only |
| `/net/mesh/<conv>/feedback` | One 144-byte `R9CF0001` record | Binary only |

Aggregate `stats` and `feedback` use nonconflicting QIDs 5 and 6. Records are volatile, unpadded, and carry granted mode zero rather than a cache lease. The synthetic `/net/mesh` export reports `VolatilityClass::Volatile`.

Authorization is evaluated on `/net/mesh` scopes under one captured policy generation:

- `READ` is required for the file and each row.
- `DELEGATE` on the aggregate stats scope is the explicit aggregate-audit grant; it is not a hardcoded legacy group bit.
- Without audit permission, callers see only rows whose verified owner matches their own provider/principal identity.
- Guardrail denies, direct denies, provider ceilings, and the anonymous ceiling all apply before row inclusion.
- Directory walks, listings, and `stat` apply the same visibility rules, so unauthorized connection names and row counts do not leak through a side channel.
- System-pool ownership grants no implicit permission.

The live registry holds at most 64 conversation rows and 64 authorized snapshot tokens. A single device read is capped at 512 records. The codec also defines a 4096-row generic snapshot bound; that larger constant is not the live device's current registration capacity.

### Stable volatile snapshots

Offset zero captures a fresh authorized snapshot containing the full-`u64` policy generation, row-set generation, and rows sorted by `(peer_node_id, conv_id)`. Continuation reads resume that token only while both generations match. A policy or row-set change returns an explicit stale-snapshot error, and the collector restarts at offset zero.

Offsets and counts are record-aligned: R9MS uses 96-byte alignment, R9CF uses 144-byte alignment, and no record is split. A short buffer is an error, not fake EOF. A valid read on an empty authorized table returns true zero-byte EOF. Text and binary stats views come from the same snapshot and expose the same values.

## R9MS v1: 96-byte aggregate edge record

All integer fields are little-endian and decoded with bounds-checked slices. Structural decode rejects wrong lengths/magic, nonzero padding, reserved lane/flag bits, invalid owners, and invalid windows. Semantic v1 validation additionally requires `feedback_scale_q8` in `13..=255`.

| Bytes | Field | Type | Meaning |
|---|---|---|---|
| `0..4` | `magic` | 4 bytes | `R9MS` |
| `4..8` | `conv_id` | `u32` | Local conversation index |
| `8..24` | `peer_node_id` | 16 bytes | Peer mesh `NodeId` |
| `24..28` | `owner_uid` | `u32` | Owner identity mapping below |
| `28` | `auth_tier` | `u8` | Owner kind mapping below |
| `29` | `active_lanes` | `u8` | Control/Metadata/Bulk bits `0x01/0x02/0x04` only |
| `30..32` | `state_flags` | `u16` | `EdgeFlags` below |
| `32..36` | `window_ms` | `u32` | Effective measurement window, at most 960 ms |
| `36..38` | `hop_count_est` | `u16` | Observed route-hop estimate; active rows use at least 1 |
| `38` | `feedback_scale_q8` | `u8` | Authoritative server Anon Q8 anchor |
| `39` | `pad0` | `u8` | Must be zero |
| `40..48` | `rx_bps` | `u64` | Rolling ingress bytes/s |
| `48..56` | `tx_bps` | `u64` | Rolling egress bytes/s |
| `56..64` | `total_rx_bytes` | `u64` | Saturating cumulative RX bytes |
| `64..72` | `total_tx_bytes` | `u64` | Saturating cumulative TX bytes |
| `72..76` | `srtt_us` | `u32` | Smoothed RTT |
| `76..80` | `rttvar_us` | `u32` | RTT variance |
| `80..84` | `min_rtt_us` | `u32` | Current 16.384-second epoch minimum RTT |
| `84..88` | `inflight_bytes` | `u32` | Unacknowledged tracked bytes |
| `88..92` | `drop_count` | `u32` | Authenticated deadline-drop total, saturated from internal `u64` |
| `92..96` | `policy_seq` | `u32` | Checked narrowing of the authoritative `u64`; overflow is an error |

Owner sentinels are typed, not overloaded real UIDs:

| Owner kind | `auth_tier` | `owner_uid` |
|---|---:|---:|
| Real anonymous principal | 0 | `0xFFFF_FFFF` |
| Federated principal | 1 | High-partition UID, not anonymous |
| Native domain member | 2 | UID below `0x8000_0000` |
| Shared system pool | `0xFF` | 0 |

`EdgeFlags` are `SOFT_MOUNT=0x0001`, `DEGRADED=0x0002`, `REKEYING=0x0004`, `RELAY_HOP=0x0008`, and `RBAC_SHAPING=0x0010`. R9CS uses a different `u32 ConnFlags` layout, including activity bits and `RBAC_SHAPING=0x80`. Typed conversion maps only identically named flags; degraded never becomes shaping, and R9CS has no binary drops field to invent during conversion.

### Companion records

`R9CS0001` is 64 bytes and carries window, connection flags, RX/TX rates and totals, SRTT/variance/minimum RTT, and inflight bytes. Its text view can include the source's authenticated drop total separately.

`R9CF0001` is the optional coherent feedback record. It adds algorithm version, exact publication tick/generation and window, previous/window drop baselines, full-`u64` policy sequence, separate security-reject total, and all four base/elastic FP10 vectors. Matching algorithm version and exact inputs allow byte-identical reconstruction; older/duplicate publication generations are discarded. A client can fall back to R9MS when feedback is unavailable rather than retrying it every frame.

## Rate accumulator ring

`RateAccumulatorRing` is fixed-size, allocation-free on telemetry paths, and organized as 16 cache-line-aligned 64-byte buckets. Each bucket represents one 64 ms tick, giving a 1024 ms ring horizon.

- A writer claims a bucket with a CAS seqlock transition and validates the tick **while holding the claim**. A delayed writer that finds an older target tick cannot charge a bucket recycled sixteen ticks later.
- Readers use at most four optimistic retries per bucket. Contended buckets contribute no width to that snapshot rather than blocking indefinitely.
- Completed throughput uses up to 15 completed buckets (960 ms). Warm-up uses the oldest nonempty completed bucket; RX and TX independently fall back to the active bucket's elapsed interval when necessary.
- Recent authenticated drops use 15 buckets including the active bucket, so a drop takes effect immediately.
- Totals are saturating `u64`. Retransmitted wire bytes count as TX but do not double-count inflight; retirement saturates and must happen exactly once.
- SRTT/variance use packed atomic EWMA updates. Minimum RTT resets per 256-tick (16.384 s) epoch and is reported only for the current epoch.

Authenticated deadline/loss drops and security rejects occupy different bucket fields and totals. Only authenticated drops participate in feedback and route congestion admission.

## Feedback curve and GCRA

The shared pure function `compute_feedback_scales` uses fixed-point `u128` intermediate math. It computes queue ratio `Q`, jitter ratio `J`, and a bandwidth-delay product with a 16,384-byte floor.

| Class | Base behavior | Elastic behavior |
|---|---|---|
| Critical | 1.0 in every regime | Never elastic |
| MemberInteractive | 1.0 nominal/mild; down to 665/1024 in heavy congestion or authenticated drops | Up to 2.0 only with low Q/J and inflight at or below BDP; metadata IOPS remain 1.0 |
| FederatedStandard / Roads | Tapers to 768/1024 in mild queueing and 256/1024 in heavy congestion/drops | Up to 1.5 under the same headroom conditions |
| ScavengerAnon | Tapers to 154/1024 in mild queueing and 51/1024 in heavy congestion/drops | Never elastic |

Any authenticated window drop forces heavy congestion, including on a cold link. `Q_fp10 > 1638` also enters heavy congestion; `Q_fp10 > 1280` or `J_fp10 > 358` enters mild queueing. Full elastic headroom requires `Q_fp10 <= 1177`, `J_fp10 <= 256`, under-BDP inflight, and no server shaping reconciliation. The jitter interval above 0.25 does not accidentally grant elastic borrowing.

`CachedFeedbackCell` publishes through two immutable slots and an atomic `(generation, slot)` descriptor. A new tick writes the inactive slot and flips the descriptor; stale or in-progress writers leave the previous coherent publication readable. Shaping is active when any base/elastic multiplier is below 1.0 or the current-window principal throttle count is nonzero.

The R9MS Q8 byte is the server's Anon base multiplier encoded as:

```text
q8 = min(255, (anon_base_fp10 * 255 + 512) / 1024)
```

This is nearest with ties upward. It is a lossy anchor, not an exact inverse for Member, Roads, or Anon. R9MS-only inspector output therefore carries `ConservativeAnchor`, `ColdAnchored`, `UnknownDrops`, or `Stale` provenance as appropriate. Only synchronized R9CF inputs support the `Synchronized` bit-exact claim.

### GCRA admission and reservations

`GcraMeter` stores an eight-byte theoretical arrival time (TAT) and returns `Allowed`, `Pace`, or `Throttle`:

- zero cost and canonical unlimited rate allow without changing TAT;
- zero rate/burst throttles without creating an implicit page of credit;
- oversize cost is rejected even on an idle meter;
- a pace longer than the allowed bound throttles without installing debt;
- accepted reservations install exactly one time increment.

Export admission happens before large allocation/dispatch. Deferred requests are capped at 64 per session and dispatch exactly once, or are canceled by flush, clunk/remove, rekey, teardown, deadline, or policy change. Failed writes and short reads reconcile actual charge. Stream-credit advertisements replace rather than add, use the 30-bit wire ceiling, and can install zero credit; a later positive replacement wakes blocked senders.

Meter debt belongs to the verified principal, not a quota ID. Policy/binding changes alone do not reset it; finite rate changes rescale it. Anonymous fairness children remain under one parent allowance. See [RBAC and quotas](rbac-and-quotas.md#debt-survives-policy-and-binding-changes) for the exact rebase rules.

## Sealed collector lifecycle

The collector owns targets, generations, pagination, denial state, budgets, and completions. Workers never mutate UI graph or window state; they return bounded completion messages to the single UI owner.

Each probe uses one sealed `Walk -> Open(EXT_OBINARY) -> Read -> Clunk` compound with `SOFT_MOUNT` and a relative `EXT_DEADLINE`. The transport requires volatile replies, records actual request/response/framing bytes, and supports active close cancellation. Relay residence is deducted from relative deadlines; expired requests become authenticated drops rather than origin work.

The lifecycle below is current host-tested behavior, with the single-probe sealed path also exercised in aarch64 QEMU. The 250 ms/zero-post-ack cancellation property has host transport evidence, not a completed desktop-QEMU quiescence gate.

```mermaid
sequenceDiagram
    participant U as meshviz UI thread
    participant C as Collector
    participant B as TelemetryBudget
    participant T as Sealed probe transport
    participant S as Mesh stats server
    U->>C: Add authenticated peer target
    C->>C: Allocate generation and schedule due work
    C->>B: Reserve worst-case request, response, and framing
    B-->>C: Reservation, or defer until a later window
    C->>T: Submit one in-flight operation for this peer
    T->>S: Compound Walk, Open OBIN, Read, Clunk with soft mount and deadline
    S-->>T: Volatile whole-record page
    T-->>C: Snapshot token, bytes, and actual wire count
    C->>B: Reconcile reservation to actual bytes
    loop Until a consistent snapshot completes
        C->>T: Next aligned page or restart after stale snapshot
        T->>S: Read next whole-record page
        S-->>T: Page from the same generation
    end
    C-->>U: Bounded completion with rows and actual bytes
    U->>U: Replace reporter table and prune stale graph state
    Note over U,T: Quiesce, removal, operator refresh, or target policy change can occur at any point
    U->>C: Invalidate generation and queued work
    C->>T: Actively cancel any in-flight request
    T-->>C: Ack within 250 ms with pre-ack and teardown byte ledger
    C->>C: Suppress retries and timers, require zero emissions after ack
```

### Anti-congestion budget and denial handling

`TelemetryBudget` uses integer windows and reservations, not estimates after the fact:

- default measurement window 1000 ms;
- active-link target 0.2%, converted to integer bytes per window;
- explicit idle floor 1536 B/s;
- burst cap eight interval allowances;
- worst-case reservation before dispatch and actual-byte reconciliation afterward;
- measured byte rate maintained even while idle;
- refill timestamp reset on quiesce/manual pause, so hidden time cannot create a resume burst.

These are local budget controls, not universal measurements of every deployment. The first probe and resume are included in accounting.

There is at most one in-flight operation per peer. Success, denial, malformed data, timeout, cancellation, and budget refusal all schedule a later due time. Denials are cached by target plus reporter/provider/principal/policy state. Only that target's authenticated policy-change notification or an explicit operator refresh re-enables probing; an unrelated node's policy update cannot do so.

Bounds include 32 peers, 32 queued operations, 64 completions, 64 denied entries, 1024 samples/baselines, and bounded history/cancellation logs. A complete successful reporter table removes samples that disappeared from that reporter while preserving independent reporters and multiple conversations between the same node pair.

## meshviz rendering and quiescence

The application retains normalized graph/layout state and builds a complete scene only when a frame is pending:

1. Begin a frame ticket.
2. Layout graph, inspector, chrome, clips, and hitboxes.
3. Prepaint bounded monochrome coverage tiles and text into the shared presenter atlas.
4. Paint a complete `PrepaintFrame` through `R9Window::draw_frame` exactly once.

Idle calls perform no layout/prepaint/paint and submit nothing. `meshviz` does not call rio's private presenter, damage-only flips, or a telemetry-time repaint path.

Coverage is bounded to 64 segments per quadratic curve, 4096 segments and 256 tiles per graph, 64×64 masks, and a 1 MiB shared monochrome atlas including glyphs. Current-frame tiles are pinned against eviction; allocation pressure omits decoration rather than growing without bound.

A violet shaping halo appears when `RBAC_SHAPING` is set or Q8 is below 255, unless the edge is degraded. Degraded amber takes precedence. The inspector shows the regime, four base/elastic multipliers, Member metadata immunity, Q8, policy generation, and reconstruction provenance. Empty graphs retain chrome but emit no graph primitives; removed edges and selections disappear in the next complete frame.

Visibility is read from `/dev/winid`, `/dev/wctl`, `/dev/wsys/vdesk`, and `/dev/wsys/vdeskmap`. Hidden windows or windows on an inactive vdesk quiesce collection; missing/malformed visibility state fails closed as quiesced. Quiescence stops new work, invalidates queued generations, actively cancels in-flight transport, and resets budget refill on resume.

### Command surface

```sh
# Deterministic fixture summary and idle-frame check.
meshviz --summary

# Present one fixture frame through the production window path, then prove idle skip.
meshviz --window-once

# One authorized live R9MS probe over an authenticated sealed session.
meshviz --probe-once \
  --live '169.254.9.1!564' \
  --domain mesh \
  --node <responder-node-id> \
  --mount /net/mesh/stats

# Sustained sealed probe with latency and actual-wire percentiles.
meshviz --probe-soak \
  --live '169.254.9.1!564' \
  --domain mesh \
  --node <responder-node-id> \
  --probes 1000

# Interactive fixture or live GUI.
meshviz
meshviz --live '169.254.9.1!564' --domain mesh --node <responder-node-id>
```

`--live` requires `--domain`. Defaults include `/net/mesh/stats`, `/mnt/factotum/rpc`, one probe for `--probe-once`, and 200 for `--probe-soak`. `--expect-denied`, `--repeat 1..64`, and `--wait-file` support gate scenarios. Attach names are not a substitute for the factotum-authenticated principal/capability context.

## Evidence and open gates

| Evidence class | What is established | What it does not establish |
|---|---|---|
| Local host run | `meshviz` manifest: 66/66 tests passed, including strict wire/golden cases, >80-row pagination, collector lifecycle/cancellation, coverage/atlas, complete scenes, and quiescence | No physical display, fleet congestion, or universal performance claim |
| Ledger host/device | Rate ring, GCRA, R9RBAC02 quota admission, R9CS/R9MS/R9CF codecs, stable authorized snapshots, sealed compound transport, relay deadline deduction, and repeated stress suites | Host mocks do not prove remote guest timing or full desktop presentation |
| aarch64 HVF QEMU | Two-guest telemetry/RBAC gate passed twice: owner and auditor returned one 96-byte R9MS row, denied persona failed, and signed policy seq 1→2 reloaded on one held sealed session | Does not prove throttled shaping, security-flood isolation, collector quiescence, or full desktop scene |
| aarch64 sustained soak | Two 1000/1000-probe runs after live reload, all at `policy_seq=2`, 465 actual wire bytes/probe and zero close bytes | Not an x86_64, fleet, physical, or active-congestion benchmark |
| Desktop QEMU | meshviz is packaged into images; the aarch64 desktop image built and booted | The gate stopped at the pre-existing D-29 font-fixture expectation before `A2-MESHVIZ` and `A2-MESHVIZ-WINDOW`; runtime window acceptance remains pending |
| x86_64 QEMU | `boot-r9-mesh-telemetry-x64` is registered | Requires an x86_64-linux venue; not executed from the recorded aarch64-darwin host |
| Minimega / physical | No program-specific fleet or physical evidence | The minimega ledger is planning only; no physical network/display claim |

Recorded soak measurements on the Apple M5 Max aarch64-darwin/HVF venue were:

| Run | Probes/s | p50 | p95 | p99 | Max | Wire bytes/probe |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 945 | 1244 µs | 1345 µs | 1816 µs | 2467 µs | 465 |
| 2 | 919 | 1245 µs | 1354 µs | 2184 µs | 2364 µs | 465 |

The host collector stress oracle separately recorded 1384 actual bytes per snapshot against a worst reservation of 7988 bytes. These are measurements, not portable targets.

Still open are QEMU throttled shaping at the specified load, authenticated-drop floors, security-flood isolation, live collector quiescence cancellation, full desktop-window execution, x86_64 QEMU, optional fleet scenarios, and authorized physical gates. The verification ledger also lists an independent `u128` mathematical model and Miri-scale interleaving checks as pending; host stress alone is not a substitute for those proofs.

Reproduction commands:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
cargo test -p ds -p port
nix run .#mesh-telemetry-host
nix run .#boot-r9-mesh-telemetry-a64
# Requires an x86_64-linux venue:
nix run .#boot-r9-mesh-telemetry-x64
```
