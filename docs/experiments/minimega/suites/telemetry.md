# `telemetry` suite

> **Status:** Planning only; all three flows are proposed and unexecuted. Fleet/minimega evidence is optional until explicitly enabled, but a selected required leg cannot be skipped.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** Anti-congestion/quiescence, live provider requota, and sustained load with its companion full-scene/lifecycle/backend assertions.

The proposed subset uses a congested `cpu01↔fossil01` link, meshviz on `term01` and `cpu04`, an unauthorized Eve client, and a signed-policy authority. The source anti-congestion scenario names a 12-node cluster; the unified harness selects its required nodes from the canonical superset and records the exact rendered set rather than creating another experiment ID.

```mermaid
flowchart LR
  DA[da01<br/>domctl signed RBAC policy]
  FS[fossil01<br/>telemetry and BulkPage endpoint]
  C1[cpu01<br/>BulkPage saturation]
  C4[cpu04<br/>Bob audit meshviz]
  T[term01<br/>Larry meshviz and vdbar]
  E[term02<br/>Eve groups 0x0000]
  V[venti01<br/>BulkPage source]
  DA --> FS
  V --> C1
  C1 ==>|40 ms jitter and saturation| FS
  FS --> T
  FS --> C4
  E --> FS
```

## `telemetry.anti-congestion-quiescence`

**Functional oracle:** Under 40 ms jitter and BulkPage saturation, probe intervals back off, telemetry stays within budget, Eve has bounded denial/no retry storm, and switching away from meshviz yields zero remote stats packets/s within 250 ms. The detailed source budgets and companion rendering assertions are retained below.

This **proposed flow** measures backoff and budgets while the link is loaded, holds Eve's policy unchanged to detect retries, and acknowledges collector cancellation before measuring the zero-emission window. Full-scene and lifecycle checks use the production presenter, not a test-only substitute.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 policy authority
  participant C as cpu01 and Venti BulkPage load
  participant FS as fossil01 telemetry peer
  participant T as term01 meshviz and vdbar
  participant B as cpu04 Bob audit meshviz
  participant E as Eve unauthorized meshviz
  Note over R,E: Proposed setup, unexecuted
  R->>T: Launch Larry meshviz through production rio presenter
  R->>B: Launch Bob audit meshviz
  R->>DA: Fix Eve policy_seq and groups 0x0000
  R->>C: Start Venti BulkPage saturation with 40 ms queueing jitter
  Note over R,E: Proposed stimulus and messages
  T->>FS: Probe remote net mesh stats during congestion
  B->>FS: Probe authorized audit rows during congestion
  FS-->>T: Return increasing rttvar and self-clocked probe feedback
  T->>T: Back off fossil01 probe interval beyond source threshold
  E->>FS: Probe each unauthorized peer
  FS-->>E: Return at most one initial Eperm per peer
  E--xFS: Emit zero retries until policy_seq changes
  R->>T: Switch vdbar away from meshviz desktop
  T->>T: Invalidate queued work and actively close in-flight collector transport
  T--xFS: Emit exactly zero remote stats packets after cancellation acknowledgement
  R->>T: Run poisoned-backbuffer disjoint-update atlas and lifecycle scenes
  T-->>R: Return full-scene backend and presentation traces
  Note over R,E: Proposed assertions
  R->>R: Verify probe backoff bounded Eve denial zero retries and zero emissions
  R->>R: Verify active and idle telemetry budgets and 250 ms window separately
  R->>R: Verify complete frames ordering clips atlas lifecycle and production backend
  Note over R,E: Proposed teardown
  R->>T: Preserve packet counts policy scene oracle cancellation and backend evidence
  R->>R: Remove jitter load and clean isolated resources
```

The complete proposed assertion set is:

- probe interval stretches automatically beyond **1,100 ms** as `rttvar_us` rises; telemetry remains **≤0.2% of active link throughput** and **≤1,536 B/s idle**;
- Eve records at most one initial `Eperm` per unauthorized peer and **zero retries** until `domctl rbac` increments `policy_seq`;
- after switching away, queued work is invalidated and in-flight transport actively closes with retransmission/timer suppression; remote `/net/mesh/stats` emission is exactly **0 packets/s**, with the **250 ms** window starting at cancellation acknowledgement and pre-ack/teardown bytes logged separately;
- backbuffer poisoning proves every scheduled frame clears/renders the complete target; idle frames submit nothing;
- alternating disjoint updates match a from-scratch oracle with no stale pixels, partial uploads, `present_damage`, or per-rectangle `show`;
- edges, halos, nodes, and inspector text preserve back-to-front order and every clip; shared atlas uploads contain expected pixels, with no double presentation or V3D-VA-as-Venus-resource substitution;
- presentation follows the backend release/vsync contract with bounded queues, not the 100 ms telemetry timer;
- removing a node removes its quad and solver influence; an empty graph yields only `Scene.background`; incremental layout matches a newly constructed `ForceLayout` oracle;
- the all-backend path preserves ordering/clipping through CPU rasterization or supported-primitive tessellation and uses rio's production `FullScenePresenter`/`Native.present`;
- exact Venus destination-rectangle pixels are not claimed without the corresponding wire extension and physical evidence.

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#11-telemetry); [anti-congestion/full-scene gate](../../../mesh-telemetry/Plan%20r9%20Lock-Free%20Mesh%20Connection%20Telemetry%20%26%20GPUI%20Visualizer%20Plan.md), lines 2381-2402; [cancellation requirements](../../../mesh-telemetry/VERIFICATION.md#3-mandatory-negative-and-adversarial-tests).

## `telemetry.live-requota`

**Functional oracle:** Move an active stream from 50M to a 4M provider ceiling through signed policy seq 1→2; converge to **4 MiB/s ±10% within 300 ms** without reconnect. Session/policy continuity is functional; timing/throughput tolerances are benchmarks until approved for the venue.

The **proposed flow** holds one sealed session and socket across `Tlease_revoke`, verifies the new signed sequence, and records the convergence measurement independently.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 domctl authority
  participant C as Active streaming client
  participant FS as fossil01 provider and stats
  Note over R,FS: Proposed setup, unexecuted
  R->>DA: Sign policy_seq 1 with sustainedBps 50M
  C->>FS: Open active Tstream on held sealed session
  FS-->>C: Apply initial provider ceiling and record socket identity
  Note over R,FS: Proposed stimulus and messages
  R->>DA: Publish signed provider-ceiling 4M at policy_seq 2
  DA->>FS: Hot-reload signed policy sequence 1 to 2
  FS->>C: Send Tlease_revoke and apply replacement stream credit
  C->>FS: Continue same Tstream without reconnect or capability reissue
  FS-->>R: Expose EXT_OBINARY stats and measured throughput
  R->>FS: Verify socket session and policy generation after convergence
  Note over R,FS: Proposed assertions
  R->>R: Verify signed sequence 1 to 2 and 50M to 4M ceiling
  R->>R: Verify zero socket reconnects and continuous session policy identity
  R->>R: Report 4 MiB/s plus or minus 10 percent within 300 ms separately
  Note over R,FS: Proposed teardown
  R->>FS: Preserve policies lease trace socket identity and benchmark samples
  R->>R: Close stream and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#11-telemetry); [live requota gate](../../../mesh-telemetry/Plan%20r9%20RBAC%20Feedback-Driven%20Rate%20Limiting%20%26%20Congestion%20Control%20Specification.md), lines 1134-1135.

## `telemetry.sustained-load`

**Functional oracle:** Exercise bounded ring/cache/meter/slot/atlas/collector pressure, malformed floods, recovery, memory/queue bounds, network overhead, and p50/p95/p99 reporting under the optional fleet-evidence umbrella. Include reset/fallback/recovery, repeat checks, and the companion full-scene/lifecycle/backend assertions; none is a separate fleet ID.

This **proposed flow** stresses each bounded component independently and together, injects malformed traffic, and then verifies recovery and scene equivalence. Measurements are reported as distributions rather than hidden functional pass thresholds.

```mermaid
sequenceDiagram
  participant R as Runner
  participant L as Load and malformed-flood driver
  participant FS as fossil01 telemetry service
  participant T as term01 meshviz production presenter
  participant B as Backend and layout oracle
  Note over R,B: Proposed setup, unexecuted
  R->>FS: Declare ring cache meter slot and collector capacity bounds
  R->>T: Declare atlas queue memory and scene lifecycle bounds
  R->>B: Initialize from-scratch full-scene and ForceLayout oracles
  Note over R,B: Proposed stimulus and messages
  L->>FS: Saturate rings caches meters slots and collector pagination
  L->>T: Saturate atlas scene updates and bounded presentation queues
  L->>FS: Inject malformed unauthenticated and replay floods
  FS-->>L: Reject malformed input without admitting peers or corrupting state
  L->>T: Remove nodes alternate disjoint updates evict atlas and idle frames
  T->>B: Render full scenes through production backend for oracle comparison
  R->>FS: Trigger reset fallback and recovery then repeat pressure checks
  FS-->>R: Return bounded memory queues recovery and network-overhead samples
  T-->>R: Return p50 p95 p99 timings scene and lifecycle traces
  Note over R,B: Proposed assertions
  R->>R: Verify every component bound malformed rejection reset fallback and recovery
  R->>R: Verify full-scene pixels ordering clips atlas lifecycle and backend contract
  R->>R: Report network overhead and p50 p95 p99 separately and repeat checks
  Note over R,B: Proposed teardown
  R->>T: Preserve capacities flood results recovery oracles and distributions
  R->>R: Stop load and clean isolated resources
```

The companion assertions retain all full-scene requirements listed for `telemetry.anti-congestion-quiescence`: complete-target clears, no idle submission, from-scratch equivalence for disjoint updates, no stale/partial/damage/per-rectangle presentation, primitive ordering/clipping, expected atlas pixels, no double presentation or invalid V3D/Venus substitution, release/vsync presentation with bounded queues, node/quad/solver removal, empty-background behavior, `ForceLayout` equivalence, CPU/supported-primitive backend correctness, and production `FullScenePresenter`/`Native.present`. Atlas eviction must not release current-frame tiles; empty graphs retain chrome but no graph primitives. Exact Venus destination-rectangle pixels remain unclaimed without the wire extension and physical evidence.

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#11-telemetry); [G13 sustained load](../../../mesh-telemetry/VERIFICATION.md#2-acceptance-matrix), line 38; [rendering companion](../../../mesh-telemetry/Plan%20r9%20Lock-Free%20Mesh%20Connection%20Telemetry%20%26%20GPUI%20Visualizer%20Plan.md), lines 2391-2402.

## Benchmarks

The source's **>1,100 ms probe interval**, **≤0.2% active-link**, **≤1,536 B/s idle**, **250 ms quiescence**, **4 MiB/s ±10% within 300 ms**, network-overhead, and p50/p95/p99 values are recorded separately with venue identity and budget approval status. Functional backoff, bounded denial/zero retries, post-cancellation zero emission, signed no-reconnect policy continuity, bounded state, malformed-input rejection, recovery, and scene/backend correctness do not disappear when benchmark reporting is separated.
