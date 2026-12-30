# Mesh telemetry and meshviz

> **Status:** Current implementation; host-tested telemetry, collector, and rendering with canonical venue evidence pending.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source.
> **Scope:** Rate rings, feedback/GCRA, the `#m` R9CS/R9MS/R9CF namespace, sealed collection, meshviz rendering/quiescence, and their evidence boundaries. Route discovery and scoped inference are covered only where they supply authenticated transport identity.

Mesh telemetry exposes authenticated connection measurements without giving every viewer the whole topology. `meshviz` collects only authorized records over sealed, bounded probes and renders the retained graph through the production `r9-gpui` frame path. Telemetry is an independent protocol namespace: its magics and record layouts are not versions of identity, RBAC, discovery, or migration formats.

Primary sources and contracts:

- [`rate_ring.rs`](../../ds/src/rate_ring.rs) and [`gcra.rs`](../../ds/src/gcra.rs): bounded measurement and shared fixed-point algorithms.
- [`mesh_stats.rs`](../../port/src/mesh_stats.rs) and [`mesh.rs`](../../port/src/mesh.rs): strict codecs and the live `#m` namespace.
- [`quota_enforcer.rs`](../../port/src/quota_enforcer.rs) and [`exportfs.rs`](../../port/src/exportfs.rs): canonical RBAC principal meters and deferred admission.
- [`meshviz`](../../sys/src/libstd_r9/examples/meshviz/src/lib.rs): [`wire.rs`](../../sys/src/libstd_r9/examples/meshviz/src/wire.rs), [`probe.rs`](../../sys/src/libstd_r9/examples/meshviz/src/probe.rs), collector, graph, inspector, and application.
- [Telemetry contract](../mesh-telemetry/decisions/telemetry.md), [concurrency contract](../mesh-telemetry/decisions/concurrency.md), [policy contract](../mesh-telemetry/decisions/policy.md), [meshviz contract](../mesh-telemetry/decisions/meshviz.md), and [golden fixtures](../mesh-telemetry/fixtures/).

## Data path and evidence status

The arrows below run from authenticated transport measurements to one scheduled presentation. The namespace, sealed probe, collector, and frame pipeline are current code. Host tests cover the wire codecs, authorization, snapshots, collector lifecycle, feedback math, and rendering paths; canonical booted-guest, minimega, and physical evidence remain pending for this cutover.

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

## Namespace, wire tags, and authorization

The real mesh device exposes:

| Path | Format | Read behavior |
|---|---|---|
| `/net/mesh/stats` | Sequence of 104-byte `R9MS` records | Binary with `EXT_OBINARY`, or equivalent text rows |
| `/net/mesh/<conv>/stats` | One 64-byte `R9CS0001` record | Binary or text |
| `/net/mesh/feedback` | Sequence of 152-byte `R9CF0001` records | Binary only |
| `/net/mesh/<conv>/feedback` | One 152-byte `R9CF0001` record | Binary only |

Aggregate `stats` and `feedback` use nonconflicting QIDs 5 and 6. Records are volatile, unpadded, and carry granted mode zero rather than a cache lease. The synthetic `/net/mesh` export reports `VolatilityClass::Volatile`.

Wire tags are fixed byte magics, not profile selectors: `R9CS0001` is the 64-byte per-connection stats record, `R9MS` is the 104-byte aggregate edge record, and `R9CF0001` is the 152-byte coherent feedback record with `version = 1` and `algorithm_version = 1`. The `policy_seq` tag carried by `R9MS` is a checked `u32` narrowing of the authoritative full `u64` policy generation and returns `PolicySeqOverflow` above `u32::MAX`; `R9CF0001` carries the full `u64` generation at bytes `56..64`.

Authorization is evaluated on `/net/mesh` scopes under one captured signed `R9RBAC\0\0` policy generation:

- `READ` is required for the file and each row.
- `DELEGATE` on the aggregate stats scope is the explicit aggregate-audit grant; it is not a hardcoded group number.
- Without audit permission, callers see only rows whose verified owner matches their own explicit owner kind, provider slot, and full-width UID.
- Guardrail denies, direct denies, provider ceilings, and the anonymous ceiling all apply before row inclusion.
- Directory walks, listings, and `stat` apply the same visibility rules, so unauthorized connection names and row counts do not leak through a side channel.
- System-pool ownership grants no implicit permission. Anonymous evaluation uses the explicit Tier-0 context; an invalid or missing caller identity or policy fails closed with permission denied.

The live device installs a signed policy through the `#m/ctl` commands `rbac <policy-path> <64-hex-trust-public-key>` or `rbac-hex <hex-policy-path> <64-hex-trust-public-key> [<hex-users-path> <hex-users-sig-path>]`. The loader reads `users` and `users.sig` beside the policy path, or the explicit hex-encoded directory body and signature paths when supplied for hex transport, verifies the canonical `R9US` directory and `R9RBAC\0\0` image against the current full-`u64` sequence floor, and rejects images over 1 MiB. The caller identity comes from the transport hook (`VerifiedIdentity`); the resolved context requires an explicit PrincipalTable row for non-anonymous identities and checks the mapped UID when present. There is no anonymous downgrade for an invalid verified identity.

The live registry holds at most 64 conversation rows and 64 authorized snapshot tokens. A single device read is capped at 512 records. The codec also defines a 4096-row generic snapshot bound; that larger constant is not the live device's current registration capacity.

### Stable volatile snapshots

Offset zero captures a fresh authorized snapshot containing the full-`u64` policy generation, row-set generation, and rows sorted by `(peer_node_id, conv_id)`. Continuation reads resume that token only while both generations and the caller match. A policy or row-set change returns an explicit stale-snapshot error, and the collector restarts at offset zero.

Offsets and counts are record-aligned: `R9MS` uses 104-byte alignment, `R9CF0001` uses 152-byte alignment, `R9CS0001` is 64 bytes, and no record is split. A short buffer is an error, not fake EOF. A valid read on an empty authorized table returns true zero-byte EOF. Text and binary stats views come from the same snapshot generation and expose the same values.

## R9MS aggregate edge record (104 bytes)

All integer fields are little-endian and decoded with bounds-checked slices. Structural decode rejects wrong length/magic, nonzero reserved bytes, reserved lane/flag bits, invalid owner kinds, invalid windows, and invalid owner UIDs. Semantic validation additionally requires `feedback_scale_q8` in `13..=255`; structural decode accepts every byte at `42`.

| Bytes | Field | Type | Meaning |
|---|---|---|---|
| `0..4` | `magic` | 4 bytes | `R9MS` |
| `4..8` | `conv_id` | `u32` | Local conversation index |
| `8..24` | `peer_node_id` | 16 bytes | Peer mesh `NodeId` |
| `24` | `owner_kind` | `u8` | `0` anonymous, `1` federated, `2` domain member, `0xFF` system pool |
| `25..33` | `owner_uid` | `u64` | Full-width verified owner UID; `0` only for anonymous/system pool, nonzero for federated/domain member |
| `33` | `active_lanes` | `u8` | Control/Metadata/Bulk bits `0x01/0x02/0x04` only |
| `34..36` | `state_flags` | `u16` | `EdgeFlags` below |
| `36..40` | `window_ms` | `u32` | Effective measurement window, at most 960 ms |
| `40..42` | `hop_count_est` | `u16` | Observed route-hop estimate; active rows use at least 1 |
| `42` | `feedback_scale_q8` | `u8` | Authoritative server Anon Q8 anchor |
| `43` | `pad0` | `u8` | Must be zero |
| `44..52` | `rx_bps` | `u64` | Rolling ingress bytes/s |
| `52..60` | `tx_bps` | `u64` | Rolling egress bytes/s |
| `60..68` | `total_rx_bytes` | `u64` | Saturating cumulative RX bytes |
| `68..76` | `total_tx_bytes` | `u64` | Saturating cumulative TX bytes |
| `76..80` | `srtt_us` | `u32` | Smoothed RTT |
| `80..84` | `rttvar_us` | `u32` | RTT variance |
| `84..88` | `min_rtt_us` | `u32` | Current 16.384-second epoch minimum RTT |
| `88..92` | `inflight_bytes` | `u32` | Unacknowledged tracked bytes |
| `92..96` | `drop_count` | `u32` | Authenticated deadline-drop total, saturated from internal `u64` |
| `96..100` | `policy_seq` | `u32` | Checked narrowing of the authoritative `u64`; overflow is an error |
| `100..104` | reserved | 4 bytes | Must be zero |

Owner identity is explicit and full-width. `OwnerKind::Anonymous` encodes `(0, 0)`; `DomainMemberUid { uid }` encodes `(2, uid.get())`; `FederatedUid { uid }` encodes `(1, uid.get())`; `SystemPool` encodes `(0xFF, 0)`. A federated or domain-member UID must be a valid nonzero full-width `Uid`, including values above `u32::MAX` such as `2^32+1`, `2^53+1`, `2^63`, or `u64::MAX`. Anonymous with a nonzero UID (including the former `0xFFFF_FFFF` sentinel), system pool with nonzero UID, zero federated/member UID, reserved owner kinds, and the former 96-byte narrow layout or old owner sentinels are rejected. No numeric sentinel or high-bit partition aliases an owner kind.

The R9MS text line (same values from the same snapshot) spells the owner kind as `auth_tier=<owner_kind>` and the full-width owner UID as `owner_uid=<uid>`, followed by `lanes`, `flags`, `window_ms`, `hop_count`, `rx_bps`, `tx_bps`, `total_rx`, `total_tx`, `srtt_us`, `rttvar_us`, `min_rtt_us`, `inflight`, `drops`, `policy_seq`, `scale_q8`, and `shaping`.

`EdgeFlags` are `SOFT_MOUNT=0x0001`, `DEGRADED=0x0002`, `REKEYING=0x0004`, `RELAY_HOP=0x0008`, and `RBAC_SHAPING=0x0010`; bits `0x0020..` are rejected. `R9CS0001` uses a different `u32 ConnFlags` layout: `0x01 CONTROL_ACTIVE`, `0x02 METADATA_ACTIVE`, `0x04 BULK_ACTIVE`, `0x08 SOFT_MOUNT`, `0x10 DEGRADED`, `0x20 REKEYING`, `0x40 RELAY_HOP`, `0x80 RBAC_SHAPING`; bits `0x100..` are rejected. Typed conversion maps only identically named flags by name; degraded never becomes shaping, activity bits have no edge counterpart, and R9CS has no binary drops field to invent during conversion.

### Companion records

`R9CS0001` is 64 bytes:

| Bytes | Field | Type |
|---|---|---|
| `0..8` | `magic` | `R9CS0001` |
| `8..12` | `window_ms` | `u32` |
| `12..16` | `flags` | `u32` `ConnFlags` |
| `16..24` | `rx_bps` | `u64` |
| `24..32` | `tx_bps` | `u64` |
| `32..40` | `total_rx_bytes` | `u64` |
| `40..48` | `total_tx_bytes` | `u64` |
| `48..52` | `srtt_us` | `u32` |
| `52..56` | `rttvar_us` | `u32` |
| `56..60` | `min_rtt_us` | `u32` |
| `60..64` | `inflight_bytes` | `u32` |

Its text view starts with `version 1` and carries the same metrics plus a separate `drops` line from the source's authenticated drop total (`0` only when the source truly has no authenticated drops).

`R9CF0001` is the optional coherent feedback record (152 bytes):

| Bytes | Field | Type | Rule |
|---|---|---|---|
| `0..8` | `magic` | `[u8; 8]` | `R9CF0001` |
| `8..10` | `version` | `u16` | `1` |
| `10..12` | `algorithm_version` | `u16` | `1` |
| `12..14` | `flags` | `u16` | Bit 0 `HEAVY_CONGESTION`, bit 1 `SHAPING_ACTIVE`; other bits rejected |
| `14..16` | reserved0 | `u16` | Zero |
| `16..20` | `conv_id` | `u32` | Conversation index |
| `20..24` | `window_ms` | `u32` | `0..=960` |
| `24..40` | `peer_node_id` | `[u8; 16]` | Same identity bytes as R9MS |
| `40` | `owner_kind` | `u8` | Same explicit owner validation as R9MS |
| `41..49` | `owner_uid` | `u64` | Full-width owner UID |
| `49` | `active_lanes` | `u8` | Same lane mask as R9MS |
| `50..56` | reserved1 | `zero[6]` | Zero |
| `56..64` | `policy_seq` | `u64` | Full authoritative policy generation |
| `64..72` | `feedback_tick` | `u64` | 64 ms ring tick (`now_ms >> 6`) of publication |
| `72..80` | `published_generation` | `u64` | Monotonic cache publication generation |
| `80..88` | `window_start_ms` | `u64` | Inclusive start of measured window |
| `88..96` | `window_end_ms` | `u64` | Exclusive end, at least start |
| `96..100` | `srtt_us` | `u32` | Raw ring metric |
| `100..104` | `rttvar_us` | `u32` | Raw ring metric |
| `104..108` | `min_rtt_us` | `u32` | Raw ring metric |
| `108..112` | `inflight_bytes` | `u32` | Raw ring metric |
| `112..116` | `prev_drop_count` | `u32` | Previous authenticated drop baseline used |
| `116..120` | `window_drop_count` | `u32` | Authenticated drops in measured window used |
| `120..128` | `total_auth_drops` | `u64` | Cumulative authenticated deadline drops |
| `128..136` | `total_security_rejects` | `u64` | Cumulative separate security rejections |
| `136..144` | `base_fp10` | `4 x u16` | Published `[Critical, Member, Roads, Anon]` base multipliers |
| `144..152` | `elastic_fp10` | `4 x u16` | Published elastic multipliers |

R9CF0001 requires binary open; ASCII reads fail. Every base/elastic multiplier must be in `51..=2048`. Version or algorithm mismatch, reserved bits/bytes, invalid owner, invalid window, and scale out of range fail closed. Matching algorithm version and exact raw inputs allow byte-identical reconstruction; older/duplicate publication generations are discarded. A client can fall back to R9MS when feedback is unavailable rather than retrying it every frame. The former 144-byte feedback layout and narrow owner fields are rejected.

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

Meter debt belongs to the verified full-width owner identity `(kind, provider_slot, u64 uid)` under the signed `R9RBAC\0\0` policy, not to a quota profile ID. Policy/binding changes alone do not reset it; finite rate changes rescale it via `rebase_debt`. Anonymous fairness children (at most 32) remain under one aggregate parent allowance. See [RBAC and quotas](rbac-and-quotas.md#debt-survives-policy-and-binding-changes) for the exact rebase rules.

## Sealed collector lifecycle

The collector owns targets, generations, pagination, denial state, budgets, and completions. Workers never mutate UI graph or window state; they return bounded completion messages to the single UI owner.

Each probe uses one sealed `Walk -> Open(EXT_OBINARY) -> Read -> Clunk` compound with `SOFT_MOUNT` and a relative `EXT_DEADLINE`. The transport requires volatile replies, records actual request/response/framing bytes, and supports active close cancellation. Relay residence is deducted from relative deadlines; expired requests become authenticated drops rather than origin work.

The lifecycle below is current host-tested behavior. The 250 ms/zero-post-ack cancellation property has host transport evidence, not a completed canonical desktop-QEMU quiescence gate.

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

A violet shaping halo appears when `RBAC_SHAPING` is set or Q8 is below 255, unless the edge is degraded. Degraded amber takes precedence. The inspector shows the regime, four base/elastic multipliers, Member metadata immunity, Q8, full `u64` policy generation, checked R9MS narrow policy sequence where applicable, and reconstruction provenance. Empty graphs retain chrome but emit no graph primitives; removed edges and selections disappear in the next complete frame.

Visibility is read from `/dev/winid`, `/dev/wctl`, `/dev/wsys/vdesk`, and `/dev/wsys/vdeskmap`. Hidden windows or windows on an inactive vdesk quiesce collection; missing/malformed visibility state fails closed as quiesced. Quiescence stops new work, invalidates queued generations, actively cancels in-flight transport, and resets budget refill on resume.

### Inference capability bridge

The meshviz/inference bridge preserves explicit provider slot, full-width principal and mapped UIDs, auth tier, full `u64` policy generation, scope ID, and effective permission mask in its signed capability. Anonymous and system-pool identities carry no UIDs; domain-member identities use provider slot `0`; federated identities use a nonzero provider slot. Missing or invalid bridge/session input fails closed, and an unauthenticated `uname` or display name never selects identity or grants model control. See the [inference bridge fixture](../mesh-telemetry/fixtures/inference-bridge-v1.json).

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

Kernel `#m` probes use the segmented `9P2000.aead` version/auth bootstrap, not the raw `r9mesh` terminal protocol used by `cpusrv`. `--profile`, `--service /mnt/export`, and the later empty `--aname` are independent settings. The protected exchange must complete with a nonzero session secret, peer node, and capability token; that exact token is carried on the sealed `Tattach`.

## Evidence and open gates

| Evidence class | What is established | What it does not establish |
|---|---|---|
| Host implementation and suites | Strict R9CS/R9MS/R9CF codecs and malformed/old-layout rejection in [`port/tests/mesh_stats.rs`](../../port/tests/mesh_stats.rs) and [`meshviz/tests/wire.rs`](../../sys/src/libstd_r9/examples/meshviz/tests/wire.rs); `#m` authorization/snapshot/served-row tests; quota admission/rebase; ring, GCRA, feedback, collector, and rendering tests | Host tests do not prove remote guest timing, active-congestion shaping, full desktop presentation, or any booted venue |
| Golden fixtures | [`r9cs-v1-golden.json`](../mesh-telemetry/fixtures/r9cs-v1-golden.json), [`r9ms-v1-golden.json`](../mesh-telemetry/fixtures/r9ms-v1-golden.json), [`r9cf-v1-golden.json`](../mesh-telemetry/fixtures/r9cf-v1-golden.json), [`q8-v1-golden.json`](../mesh-telemetry/fixtures/q8-v1-golden.json), [`four-class-v1-golden.json`](../mesh-telemetry/fixtures/four-class-v1-golden.json), and [`inference-bridge-v1.json`](../mesh-telemetry/fixtures/inference-bridge-v1.json) | Fixtures fix current byte layouts and curve vectors; they are not live-device evidence |
| aarch64 QEMU | No canonical mesh-telemetry gate has been recorded after the unified RBAC and full-width owner cutover | Earlier pre-cutover runs used narrower formats and are historical, not evidence for this layout |
| x86_64 QEMU | `boot-r9-mesh-telemetry-x64` is registered | Requires an x86_64-linux venue; not executed from the recorded aarch64-darwin host, and not inferred from host tests |
| Minimega / physical | No program-specific fleet or physical evidence | Minimega and physical network/display claims remain pending |
| Desktop QEMU | meshviz packaging and desktop registration exist in source | Runtime window acceptance and quiescence gates remain pending; host/mock scene tests are not desktop-QEMU evidence |

Still pending are canonical QEMU evidence for throttled shaping at the specified load, authenticated-drop floors, security-flood isolation, live collector quiescence cancellation, full desktop-window execution, x86_64 QEMU, optional fleet/minimega scenarios, authorized physical gates, and the independent `u128` mathematical/Miri-scale interleaving checks listed in the [verification ledger](../mesh-telemetry/VERIFICATION.md) (whose pre-cutover entries remain historical).

Reproduction commands:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/meshviz/Cargo.toml
cargo test -p ds -p port
cargo test -p port --test mesh_stats --test mesh_stats_namespace
cargo test -p port --test quota_enforcer --test exportfs_rbac_reclaim
nix run .#mesh-telemetry-host
nix run .#boot-r9-mesh-telemetry-a64
# Requires an x86_64-linux venue:
nix run .#boot-r9-mesh-telemetry-x64
```
