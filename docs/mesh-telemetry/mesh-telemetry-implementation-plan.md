# Mesh Telemetry, RBAC Feedback, R9MS, and Meshviz — Unified Implementation Plan

**Status:** proposed implementation package; no mesh telemetry, quota, or meshviz implementation has landed
**Execution matrix:** [EXECUTION.md](EXECUTION.md)
**Single orchestrator handoff:** [HANDOFF.md](HANDOFF.md)
**Evidence ledger:** [VERIFICATION.md](VERIFICATION.md)

## 1. Objective

Deliver one coherent program across all three subsystem specifications:

1. A safe, bounded lock-free telemetry ring and authenticated mesh instrumentation.
2. Versioned quantitative RBAC policy, deterministic four-class congestion feedback, GCRA enforcement, live re-quota, and administration.
3. Strict `R9CS0001`/R9MS wire service with volatile OBIN reads, RBAC filtering, text parity, and deterministic inspector inputs.
4. A native `meshviz` application with an anti-congestion collector, correct graph lifecycle, four-class inspector, and complete-scene rendering through production `r9-gpui` presentation.

One orchestrator executes all tracks using [HANDOFF.md](HANDOFF.md). Work is divided into independently testable contracts and exclusive file ownership, not four unrelated rewrites.

## 2. Source-of-truth order

The package documents have this precedence:

1. This unified implementation plan and the M0 frozen-contract amendments it requires.
2. [EXECUTION.md](EXECUTION.md) for dependencies and exclusive ownership.
3. [VERIFICATION.md](VERIFICATION.md) for evidence and acceptance.
4. The subsystem documents for design rationale and reference algorithms:
   - [Lock-Free Mesh Connection Telemetry & `meshviz`](<Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md>)
   - [RBAC Feedback-Driven Rate Limiting & Congestion Control](<Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md>)
   - [`R9MS` Record & Four-Class Multipliers](<Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md>)
5. Existing production code and signed/wire specifications, including `../r9-rbac-stacked-acl-spec.md` and the full-scene package.

The long-form source excerpts are references, not paste-ready code. Where they conflict with current code or this plan—obsolete `sys/src/cmd` paths, `OMODE_BINARY`, `gpui-kit`, `fs_aead`, upstream `Application`/`PathBuilder`, section `0x05`, Q8 floor math, 32-bit quota payloads, or synchronous pacing—the unified plan wins.

## 3. Current-state baseline

| Area | Actual starting point | Implementation consequence |
|---|---|---|
| Rate/feedback | No `ds/src/rate_ring.rs` or `ds/src/gcra.rs`; existing RTT/route telemetry has different units and mutable state | Implement new bounded DS modules and explicit microsecond/nanosecond conversions |
| RBAC | `sys/src/lib/r9-rbac` provides signed boolean policy and live fencing; no quotas; current evaluators are not the proposed TPHT representation | Extend the shared crate with a versioned format and wider effective evaluation; do not create `port/src/rbac.rs` |
| Export enforcement | `exportfs` has authentication, hot policy attachment, fid metadata, stream credit, and synchronous dispatch | Preserve those seams; add verified identity, bounded meters, exact-once pacing/cancellation, and real clocks |
| OBIN | `OpenFormat`/`O_BINARY` and per-open state already exist in kernel and userland | Extend existing open-format state; do not add `OMODE_BINARY` or a parallel format channel |
| Mesh service | Real device is `port/src/mesh.rs`; no stats files, R9MS codec, or quota enforcer | Add the namespace and strict wire service to the real device and its snapshot model |
| User programs | Native programs live under `sys/src/libstd_r9/examples`; no meshviz | Create a standalone manifest-path-tested crate there and register it explicitly in packaging/gates |
| Collector transport | No `r9_gpui::fs_aead`; classic `r9-9p::client` lacks the required extended compound | Implement a GPUI-independent sealed extended client or an explicitly approved narrow devmnt ABI |
| Rendering | Native `Scene`, `R9Platform`, `R9Window`, frame phases, shared atlas, and full-scene oracles exist; no path primitive | Use bounded monochrome coverage sprites and `R9Window::draw_frame`, not gpui-kit or a private presenter |
| Production display | CPU full-scene works in host/oracle paths; Mali is fail-closed; physical gates remain pending | Keep host, packet, QEMU, and physical evidence separate; never claim hardware from mocks |
| Multi-board | Only one Orange Pi venue is assumed; Raspberry Pi is out of project scope without owner approval | Two-node correctness uses QEMU; physical distributed and V3D claims remain venue/scope gated |

## 4. Non-negotiable invariants

### 4.1 Safety, security, and bounded resources

- Safe Rust with zero new `unsafe` blocks and no raw struct transmutation. New DS modules carry their own `#![forbid(unsafe_code)]` rather than relying on the crate root.
- No new syscall, 9P envelope change, certificate churn, proprietary runtime, vendor GPUI import, or unbounded table/channel/timer/packet allocation.
- Every wire structure has explicit little-endian codecs, checked lengths/offsets, reserved-bit validation, and golden malformed-input tests.
- Only authenticated RX/TX, RTT, inflight, and deadline events affect congestion. MAC/replay/route-header rejection telemetry is separate and cannot let an unauthenticated flood force Member/Roads/Anon throttling.
- Preserve verified provider slot, claims, mapped UID, auth tier, and policy sequence in session identity. A UID-only or first-provider fallback is not quota identity.
- Anonymous fairness buckets share one aggregate parent meter. Per-connection/session tables cannot multiply the domain anonymous allowance.
- Public-inference controls are scoped to remote `/mnt/llm` and exported GPU admission. They never affect local GPUI, `/dev/wsys`, meshviz, display release, or presentation.
- Fixed-capacity meter/graph/atlas/diagnostic state has checked admission and deterministic reclamation. No quota-ID change, path change, or slot reset may erase debt or multiply allowance.

### 4.2 Telemetry and wire service

- `R9CS0001` remains 64 bytes and R9MS v1 remains 96 bytes unless M0 approves a versioned extension. No record is split across a read result.
- R9MS byte 38 is the authoritative server Anon Q8 anchor and byte 39 is zero. Text and binary formats expose the same metrics, including `min_rtt`, drops, `scale_q8`, and `shaping`.
- Per-connection and aggregate flag namespaces are distinct and translated explicitly. A degraded bit in one format must never become a shaping bit in another.
- Real anonymous UID `0xFFFF_FFFF` is not reused for shared-system ownership. M0 assigns and documents a reserved system-owner sentinel and validates all real UID mappings.
- Authoritative policy generation is `u64` end-to-end: evaluator, `HandlePermit`, `FidMeta`/`FidAction`, leases, cached metadata, and invalidation never truncate it. M0 amends the existing low-32-bit fencing specification. R9MS v1's `u32 policy_seq` uses checked encoding with an explicit overflow error/version rule, never silent truncation; coherent newer records carry the full width. Boundary tests cover `u32::MAX`, `2^32`, and stale-generation rejection.
- Aggregate reads are volatile, unpadded, RBAC-filtered, record-aligned, and pagination-consistent. A generation/snapshot rule prevents duplicates or omissions when rows or policy change between offsets.
- Strict decoders reject malformed records and trailing bytes. An empty authorized table is distinct from corruption, denial, cancellation, or transport failure.

### 4.3 RBAC and enforcement

- Existing R9RBAC01 decoding remains valid. Quota profiles require a new versioned policy format; section `0x05` is already the IndexArena and cannot be reused.
- Existing scope/rule fields (`scope_id`, `role_id`, `allow`, `guard_deny`) remain intact. There is no lossy 32-bit `(perm_mask, quota_id)` replacement and no zero-memory/TPHT claim without a measured representation.
- `QUOTA_UNLIMITED` distinguishes wire `u64/u32::MAX` values from protocol-capped stream windows. Zero rate/burst means denied/no credit, never an implicit 4 KiB allowance.
- GCRA uses wide checked arithmetic, explicit oversized-request policy, zero/unlimited rates, monotonic-time behavior, reservation commit/cancel, safe quiescent reset, and defined debt rebasing on live re-quota. CAS retry is lock-free, not wait-free.
- Cached feedback publishes one coherent versioned state. Readers never combine ticks, regimes, base scales, elastic scales, or flags from different publications; tick zero and stalled-writer cases are specified.
- Pacing never sleeps under the export session lock. Deferred requests have bounded state, timers, exact-once replies, `Tflush` cancellation, teardown cleanup, and deadline rebasing. Until that lands, paced profiles fail closed rather than blocking control traffic.
- `Tclunk`, `Tflush`, rekey, and lease control progress independently of saturated data meters. Exemption does not substitute for implementing actual `Tflush` semantics.
- Advertised `EXT_STREAM_PRIO` is replacement credit and exactly matches installed `StreamEngine` state. Short reads, stream open/data/credit/fin, zero-credit wakeup, and failed precharges are reconciled explicitly.

### 4.4 Meshviz and full scene

- Native `r9-gpui`, not `gpui-pre`, `gpui-kit`, upstream `Application`, or a new path pipeline.
- UI state has one owner. Peer workers return bounded raw results and actual wire-byte counts; they never mutate graph/layout state or present.
- Every peer has bounded single-flight work, generation-checked cancellation, adaptive scheduling, and a denied cache scoped to that reporter/principal/policy state. Quiescence/removal/shutdown invalidates queued work and actively cancels/closes in-flight transport, suppressing retransmissions and timer activity; local result invalidation alone is insufficient.
- Edges retain `(reporter, conv_id, endpoints)` identity and per-reporter previous-drop state. Complete successful tables remove stale reporter samples; reciprocal reports do not blindly overwrite one another.
- Every scheduled frame runs Layout → Prepaint → Paint through native frame APIs, emits a complete ordered scene with explicit background, and presents once through `R9Window::draw_frame`. Idle frames do no work.
- Damage and telemetry timestamps are scheduling/diagnostic inputs only. No partial upload, `present_damage`, per-rectangle `show`, direct flip, or telemetry-as-vsync path exists.
- Curves and nodes use bounded antialiased monochrome coverage sprites in the shared presenter atlas. Do not use polychrome sprites as a software-faithful RGBA path or rounded quads as cross-backend node dots.
- Meshviz does not call rio's private `Native::present`. Rio composites the published client frame through its own production path.

## 5. M0 — Frozen-contract corrections before parallel implementation

M0 is a hard gate. The integration/spec lead is the sole unified-package editor and lands versioned documents and RED oracles before dependent code starts. M0.2–M0.5 agents write only their uniquely named `decisions/` documents and named fixtures/models, except that M0.2 also exclusively edits `docs/r9-rbac-stacked-acl-spec.md`; the integration lead merges those decisions and reviews/merges that spec without co-editing it.

### 5.1 Policy format and quota evaluation

1. Amend `../r9-rbac-stacked-acl-spec.md` with an owner-approved versioned quota envelope. R9RBAC01 remains readable; the new format receives a distinct magic/version and unoccupied quota section/binding layout.
2. Define 24-byte profile records, reserved IDs, provider/user/scope bindings, flag/reserved validation, and canonical serialization. Do not use occupied section `0x05`.
3. Define a wider `EffectivePermission { perm_mask, quota_id, ... }` evaluation result that preserves allow/guard semantics. Measure memory rather than claiming zero overhead.
4. Pin the five-tier quantitative lattice, flag join/meet rules, non-overridable provider/ancestor ceilings, and full-width `u64` quota-aware live handle fencing. Amend the older low-32-bit `HandlePermit` specification and define migration for export fid/lease/cache metadata.
5. Use canonical `mesh.rbac` configuration/CST paths and one overflow-checked quantity parser shared by nixcfg and domctl.

**Gate:** old signed policies decode unchanged, new golden vectors are unambiguous, and the owner approves the format and `port/src` integration direction.

### 5.2 Q8 and four-class inspector semantics

Use round-to-nearest, ties upward, for the server Anon anchor:

```text
q8 = min(255, (base_fp10[3] * 255 + 512) / 1024)
```

This yields the intended canonical values: `51 → 13`, `154 → 38`, `256 → 64`, `768 → 191`, and `1024 → 255`. Q8 is lossy and is never inverted to invent exact FP10 values. Structural wire decode accepts every byte; semantic validation defines the current anchor range and reserved future behavior explicitly.

The four-class inspector remains four-class:

- Raw ring metrics and an explicitly tracked per-reporter drop delta drive the shared deterministic class curve.
- The server Anon Q8 anchor validates shaping and can select a conservative canonical regime/floor. It does not continuously interpolate Member or Roads values.
- Cold links apply the server anchor rather than returning unity early.
- `prev_drop_count = None` means unknown, not zero. Provenance distinguishes synchronized, unknown, stale, and conservative-anchor states.
- Per-reporter/per-conversation baselines replace global previous drops and global maximum policy sequence.
- The UI shows regime, base/elastic values, Member metadata immunity, policy sequence, and Anon anchor/provenance—not only four percentages.

A 96-byte v1 record plus a client poll interval cannot prove bit-exact live server reconstruction when the server and client drop windows differ. Therefore:

- R9MS v1 supports deterministic four-class reconstruction with explicit provenance and authoritative Anon state, but no claim of bit-exact live server state.
- Final bit-exact inspector acceptance requires an M0-approved versioned coherent feedback record carrying the feedback tick/algorithm version and the exact drop baseline/window needed to evaluate the same inputs, without an extra probe. Its negotiation and policy-sequence width are specified before implementation.
- Host oracle equality is required only with synchronized inputs. Conservative reconciliation tests must not claim that Q8 encodes exact FP10 values.

**Gate:** canonical Q8 vectors, cold-anchor behavior, unknown drops, synchronized curve sweeps, and conservative anchor cases have one shared implementation and precise UI provenance.

### 5.3 GCRA, feedback publication, and pacing

1. Specify GCRA with `u128` comparisons, explicit `cost > burst`, zero/unlimited rate and burst handling, and safe reset/rebase rules. Reject or explicitly preauthorize oversized cost; never allow it accidentally at idle.
2. Clamp Q/J ratios before narrowing and use wide interpolation arithmetic. Authenticated drops force heavy handling even on a cold link.
3. Replace cache read-write races with a versioned publication protocol or one coherent packed state. Define stale reads, writer rollback, tick zero, and wrap-safe drop deltas.
4. Define reservation commit/cancel and live rate-change debt behavior before any `Pace` result can reserve TAT.
5. Design bounded deferred pacing outside the session lock, including real `Tflush`, exact-once reply, timeout/deadline, teardown, and control progress. No synchronous sleep is accepted.
6. Define actual stream-credit installation, zero-credit wakeup, and failed-charge rollback before quota-driven window advertisements.

**Gate:** an independent mathematical model and interleaving tests cover oversize, cancellation, rebase, cache races, cold drops, and control cancellation before export integration.

### 5.4 R9MS service and reconstruction ABI

1. Pin strict 64/96-byte layouts, typed flag translation, owner sentinel, authenticated drop definition, Q8 rule, policy-sequence width, and text parity.
2. Define whole-record offset/count behavior, maximum snapshot size, and stable pagination generation across RBAC/policy changes.
3. Define snapshot contents and memory-ordering guarantees for the rate ring. If conservative snapshots are intended, state exactly which fields can be approximate; do not claim untorn fields from a protocol that does not provide them.
4. Define the optional/versioned coherent feedback record needed for exact live reconstruction, its negotiation, and its backward compatibility.
5. Separate authenticated deadline drops from security rejections in both counters and UI.

**Gate:** golden binary/text vectors and malformed/pagination cases pass before service or collector implementation.

### 5.5 Meshviz application and rendering ABI

1. Target `sys/src/libstd_r9/examples/meshviz/` as a standalone crate. No `gpui-kit`, `gpui-pre`, `fs_aead`, or upstream `Application` dependency.
2. Freeze strict decoder, collector result, peer generation, multi-link identity, pagination, and quiescence/cancellation contracts before parallel UI/kernel work.
3. Use bounded quadratic flattening/capsule coverage rasterization into monochrome sprites, with explicit segment/tile/atlas/memory ceilings and protected current-frame tiles.
4. Add a narrow `R9Window` shared-atlas accessor so `TextPainter::with_shared_atlas` and the selected presenter use the same atlas.
5. Inject backend factories explicitly through platform construction; software is the honest initial path and Mali remains fail-closed without a production backend.
6. Define an empty graph as no graph primitives while background/panels/inspector chrome remain. Use a deterministic scene oracle, not a fresh force solver with different retained velocities.
7. Freeze the authenticated principal-capability bridge from sealed transport to remote inference, including provider/principal/policy identity and fail-closed behavior. Do not use unauthenticated `uname` for session ownership or model control.

**Gate:** a fixture-driven vertical slice renders a complete scene through `R9Window::draw_frame` while kernel work proceeds against the frozen R9MS ABI, and the inference identity bridge has an executable authenticated test fixture.

## 6. Target architecture

```text
Authenticated mesh/route events + real monotonic clock
  -> bounded RateAccumulatorRing slots
  -> coherent RateRingSnapshot + authenticated recent-drop window
  -> shared ds::gcra fixed-point feedback / coherent cache
  -> versioned r9-rbac quota evaluation
  -> bounded principal/domain meters + deferred exact-once enforcement
  -> R9CS0001 / R9MS volatile OBIN service with RBAC-filtered stable snapshots
  -> extended sealed compound client
  -> bounded meshviz collector
  -> retained graph + four-class provenance
  -> complete coverage-sprite Scene through R9Window::draw_frame
  -> rio production client composition and backend release/vsync
```

Route scoring is a consumer of trustworthy telemetry, not a producer of it. Public-inference admission is a separate scoped consumer of RBAC policy and does not share presentation guardrails.

## 7. Component implementation contracts

### 7.1 Race-safe rate ring and snapshots

Implement `ds/src/rate_ring.rs` with 16 cache-line-aligned 64 ms buckets, a bounded reader, and module-level unsafe prohibition. Reuse the writer-fence pairing proven in `ds/src/slab.rs`.

The reference `ensure_tick → fetch_add` protocol is rejected: a delayed writer could contaminate a bucket recycled sixteen ticks later. Use a proven generation-validation/compensation protocol, per-writer sharding with reduction, or another design that passes a deterministic paused-writer ABA test. Rotation must publish writer state with the required release fence before clearing/storing fields.

Specify and test:

- Which fields form a coherent bucket snapshot and which global fields are approximate live metrics. Ordinary counter updates do not magically create a point-in-time global snapshot.
- Bounded wait-free reader attempts versus lock-free CAS writers; do not call every operation wait-free.
- Warm-up `window_ms`, independent RX-only/TX-only active-bucket fallback, idle aging, and backward monotonic-clock inputs.
- Saturating/monotonic total counters and wrap-safe recent-drop windows. Do not use wrapping `u32` cumulative drops.
- Exact inflight-byte retirement once per frame/ACK/reconciliation and an explicit retransmission byte-accounting rule.
- Sixteen-second minimum-RTT epoch behavior without assuming `min_rtt_us <= srtt_us` during rotation.
- Recent authenticated deadline-drop history suitable for the selected feedback window, separate from security rejections.
- Fixed slot count and no allocation during telemetry reads. Slot metadata is published before active, deactivated before recycling, and generation-revalidated after snapshot.

**Host gate:** exact 960 ms arithmetic, paused-writer ABA, rotation stress, warm-up/one-direction traffic, backward time, idle horizon, drop recovery, minimum epoch, and static bucket size/alignment assertions.

### 7.2 Strict wire, compound OBIN, volatility, and deadlines

Implement explicit `ConnFlags` and `EdgeFlags` with lossless conversion functions and distinct connection/edge wire structs. R9CS decode does not claim to preserve unrepresented fields such as drops.

Complete the existing `O_BINARY`/`OpenFormat` path through `Tcompound`: userland request construction, sealed adapter, kernel server, and `r9-9p` server must stop forcing ASCII. Preserve volatility on `Rcompound`, including a trailing clunk. Ordinary ASCII behavior remains unchanged.

Implement a GPUI-independent probe client using existing sealed-session/framing components or an explicitly approved narrow devmnt fast path. `PeerTarget` includes authenticated endpoint/session information, not only a mounted path. Add direct local binary-open support only if the local namespace route requires it.

Transport requirements:

- Exact `Walk → Open(OBIN) → Read → Clunk` compound with `SOFT_MOUNT` and relative `EXT_DEADLINE`.
- Real monotonic time replaces production `NOW = 0`/`now = 0`; checked milliseconds/nanoseconds conversions are shared.
- Every relay deducts residence time with the existing deadline helper and drops expired telemetry.
- Volatile replies use class `0x80`, granted mode zero, no page alignment, no bulk conversion, and no page-cache retention.
- Request and response byte counts include framing and are returned to the collector for actual debt reconciliation.

**Host/packet gate:** exact sealed bytes, binary compound result, ASCII control, trailing-clunk volatility, relay deduction/expiry, and existing ordinary OBIN regression suites.

### 7.3 Versioned RBAC quota policy and administration

Extend `sys/src/lib/r9-rbac`, not a new port-side policy implementation. Preserve the current signed R9RBAC01 decoder and add the M0-approved versioned quota format and wider evaluation result.

Implement:

- Profile table and bindings with reserved unlimited/default-anon records, strict flags/reserved bytes, and protocol-capped runtime conversion.
- Five-tier join/meet, direct override, path guardrails, provider ceilings, anonymous ceiling, and deterministic profile interning.
- Full allow/guard semantics and quota-aware handle/lease/stateless invalidation.
- Canonical `mesh.rbac` nixcfg schema and lossless domctl CST verbs using the same quantity parser and topological compiler pass.
- `domctl rbac explain` output containing effective permissions, profile, QoS, flags, provider clamp, and policy sequence.

**Gate:** signed golden vectors, malformed sections, old-policy compatibility, lattice differential tests, deterministic CST output, and live fencing with no certificate reissue.

### 7.4 Coherent feedback and bounded enforcement

Put one pure fixed-point curve in `ds::gcra` and reuse it in server and inspector code. Use wide arithmetic, explicit jitter boundaries, cold authenticated drops, recent-window drop deltas, and Member Metadata immunity. Close the `0.25 < J <= 0.35` gap that would otherwise grant full elastic borrow after failing the elastic gate.

`CachedFeedbackCell` publishes one coherent generation with commit protection against stale refresh. It has defined latch/recovery windows; a one-tick drop counter is not mislabeled as a 960 ms latch.

`port/src/quota_enforcer.rs` contains only pure bounded meter/verdict logic initially:

- Fixed-capacity listener/domain-owned table with safe idle reclaim and no reset during charges/open fids.
- Verified provider/principal/scope identity and stable debt across quota-ID or path changes.
- One aggregate anonymous parent plus bounded fairness children.
- Byte/IOPS/FID acquisition, rollback, release, and actual short-read reconciliation.
- No sleeping; deferred pacing state is driven by the export integration owner.
- Current-window throttle snapshots for R9MS shaping state.

Export integration then adds real clocks, bounded early admission, deferred exact-once replies, `Tflush`, teardown cleanup, live debt rebase, and actual replacement-credit installation. It must not charge after a large frame allocation when the requirement is early rejection.

**Gate:** independent GCRA model, oversize/zero/unlimited cases, CAS/reset interleavings, anonymous aggregate ceiling, cancellation/flush/rekey progress, no sleep under lock, credit agreement, and zero-credit wakeup.

### 7.5 Authenticated registry and R9MS namespace

Attach ring slots to stable conversation/route state in the real `port/src/mesh.rs` registry. Allocate new nonconflicting QIDs after existing entries. Implement per-connection and aggregate stats on that device rather than a parallel namespace abstraction.

Owner identity uses structured internal `Option<PrincipalUid>`/owner kind. For R9MS v1, `auth_tier = 0xFF` denotes a shared system pool with `owner_uid = 0`; actual anonymous rows use `auth_tier = 0` and `owner_uid = 0xFFFF_FFFF`. No real/federated UID is reused as a system sentinel, and system ownership grants no implicit permission.

Authorization captures one policy generation per snapshot and evaluates directory walk/stat/listing as well as aggregate rows where required by the topology-confidentiality contract. Deny/guardrail/provider ceilings precede owner/group/auditor grants. Audit authority comes from real configured RBAC/capabilities, not a hardcoded `GROUP_AUDIT = 0x0008` bit.

Binary and text pagination resume correctly. A sub-96-byte destination is a short-buffer error, not fake EOF. A stable per-open/read-generation authorized snapshot prevents mixed policy/row generations. Shaping comes from actual current-window scale/throttle state, not Q8 alone.

**Gate:** owner/auditor/deny/provider/anonymous/system rows, no unauthorized directory leak, exact 96/192-byte cases, fresh volatile reads, text parity, stable pagination, and fixed-capacity slot exhaustion.

### 7.6 Bounded anti-congestion collector

Implement strict decoding with a hard record/byte cap and aligned pagination until a consistent snapshot completes. Preserve independent samples for multiple conversations between one node pair.

The UI thread exclusively owns graph state, layout, selection, painter, scheduler, and window. Worker completion messages carry `(target, generation, result, actual_wire_bytes)` through a bounded channel; late generations are discarded.

`TelemetryBudget` uses integer arithmetic and a defined measurement window:

- Start with no spendable burst beyond the chosen per-interval allowance.
- Reserve worst-case request plus maximum response/framing bytes, not a truncated degree estimate.
- Reconcile actual bytes and maintain measured rates even while idle.
- Reset refill time on quiesce/manual pause so hidden time cannot refill a resume burst.
- Apply the 0.2% active-link target with explicit idle 1,536 B/s and burst semantics; do not claim an impossible 0.2%-of-zero guarantee.
- One in-flight operation per peer, with the next due time scheduled after success, denial, malformed response, timeout, or cancellation.

Quiescence uses actual `/dev/winid`, `/dev/wctl`, vdesk map/event state. It prevents newly scheduled probes, invalidates queued work, and actively cancels/closes in-flight transport with retransmission/timer suppression. Local generation invalidation only discards completions and cannot prove wire silence. The transport reports cancellation complete within 250 ms; from that acknowledgement onward, zero telemetry requests/replies/retransmissions/timer packets are permitted. Packets emitted before acknowledgement are captured separately, and any close frame is accounted as teardown traffic rather than hidden from the log.

Denied probes revalidate only after that target's authenticated policy-change notification or explicit operator refresh, never because an unrelated node increased a global sequence maximum. Peer discovery is refreshed dynamically and bounded. Successful complete tables prune stale reporter samples; removed selections/layout coordinates/solver influence are cleared.

**Gate:** first-probe and resume budgets, single flight, >80-record pagination, independent drop histories, per-target denial, dynamic removal, zero new quiesced packets, bounded memory, and no history cloning per frame.

### 7.7 Native meshviz rendering and inspector

Create `src/{main,wire,probe,collector,layout,view}.rs` under the actual standalone example crate. Use fixture streams before live transport is ready.

For each scheduled frame:

1. Begin the bounded frame scheduler.
2. Build complete graph/inspector geometry, clips, and hitboxes in Layout.
3. Tessellate bounded quadratic curves and rasterize capsule/round-join coverage into monochrome masks. Create/update shared-atlas resources in Prepaint.
4. Emit explicit background, panels, all violet halos, edge cores, node masks/labels, then inspector selection/text in deterministic order.
5. Build the native Prepaint frame and call `R9Window::draw_frame` once; complete the ticket only after the resulting presentation outcome.

Coverage generation has maximum segments, tile dimensions, tiles per graph, atlas bytes, and stale-generation rejection. Current-frame tiles are protected from eviction. A narrow `R9Window` accessor supplies the presenter atlas to `TextPainter::with_shared_atlas`.

The inspector shows regime, four base values, elastic ceilings where applicable, Member `0.65x bulk / 1.00x meta`, Anon bulk gating, policy sequence, Q8 anchor, and reconstruction provenance. Degraded/amber takes precedence over shaping violet; clearing either state removes its primitive next frame. Empty graphs retain chrome but no graph primitives. Oracle comparisons use deterministic scenes, not fresh solver positions.

**Gate:** CPU and available packet/mock backends match the full-scene oracle, shared atlas pixels/lifetimes pass, clipping/order/removal pass, idle frames submit nothing, and there is no double presentation or private presenter.

### 7.8 Route scoring and scoped public-inference controls

Implement route scoring only after telemetry is trustworthy. Use normalized flags, cold-link priors, inflight headroom, RTT/jitter, and recent/decayed authenticated drop penalties so old drops do not permanently poison a route. Preserve explicit union priority and checkpoint isolation; add anti-flap hysteresis and use real rebind/preference interfaces.

Public-inference work is separately owned and scoped. M0.5 freezes an authenticated principal-capability bridge from the enclosing sealed transport to the inference service; M4.3 implements that transport bridge, and M5.3 consumes it. Ownership and model load/reset permission never derive from unauthenticated `uname`. If the bridge cannot carry verified provider/principal/policy identity, the service fails closed rather than creating shared anonymous state.

Bind anonymous/session count, prompt/output/token memory, model load/reset permission, per-principal ownership, and CPU/GPU admission for remote `/mnt/llm` and exported GPU service. Network quotas alone are insufficient. These controls must not alter local meshviz or presentation.

## 8. Execution phases

Task IDs and exclusive files are normative in [EXECUTION.md](EXECUTION.md).

### M0 — Contract freeze and RED oracles

Land all §5 decisions, owner approvals for versioned policy/port direction, current production maps, golden ABI vectors, and failing vertical-slice tests. Record active worktrees and conflicts with other rendering workstreams.

**Gate:** no unresolved section ID, sentinel, Q8, identity, drop-window, cache, pacing, or transport ambiguity remains. No production code starts before this gate.

### M1 — Lead scaffolding, independent primitives, and fixture vertical slices

M1.0 first lands compile-only `ds`/`port` module declarations, frozen snapshot stubs, the standalone meshviz manifest/dependencies, and named test-registration skeletons. This gives every later module and test an owner and build target.

In parallel after M1.0:

- Implement the race-safe rate ring.
- Implement versioned r9-rbac quota records/evaluator and golden old/new policies.
- Implement strict R9CS/R9MS codecs and shared golden vectors.
- Create the meshviz standalone shell, fixture decoder interface, and coverage-sprite recording oracle.

**Gate:** each primitive passes focused host tests without live mesh integration; no agent edits another track's files. The M0 snapshot ABI lets the wire agent work concurrently with ring implementation rather than waiting for the full ring.

### M2 — Feedback, compound transport, and configuration

In parallel after the corresponding M1 APIs:

- Implement shared feedback/GCRA and coherent publication.
- Thread compound OBIN in ordered M2.2 kernel API, M2.5 userland client/server, and M2.6 sealed export/clock assignments, then prove volatility, soft-mount, deadline, trailing-clunk, and real-clock behavior end to end.
- Add canonical nixcfg quota schema and start domctl compiler/CST work.
- Build native meshviz coverage rendering and shared-atlas integration against fixtures.

**Gate:** synchronized feedback oracles, exact compound packet traces, canonical config fixtures, and fixture complete-scene rendering all pass.

### M3 — Authenticated instrumentation, quota core, and administration

- Instrument real route/session RX/TX/RTT/inflight/deadline events and bounded slot lifetime.
- Implement the bounded principal/domain meter core, verified identity metadata, and full-u64 handle/fid/lease/cache generation tracking.
- Finish domctl quantitative compiler, signing, explain, and live fencing.
- Advance collector strict pagination, budget, generation, and lifecycle code against recorded fixtures.

**Gate:** packet-byte/inflight accuracy, no cross-generation slot mixing, anonymous aggregate ceiling, safe debt/reset, and deterministic administration pass.

### M4 — Export enforcement and live R9MS service

- Land deferred exact-once pacing, flush/cancellation, replacement credit, live re-quota, and early admission through the single export owner.
- Add stable RBAC-filtered volatile stats snapshots and nonconflicting namespace entries.
- Integrate the sealed probe client, active transport cancellation, and live collector only after the service/transport gates pass. The same probe owner supplies the authenticated principal-capability bridge consumed by inference.

**Gate:** two authorized identities receive correct fresh rows, control progresses under saturated meters, actual credit agrees on both ends, and no pacing sleep or unauthorized topology leak exists.

### M5 — Meshviz production, route scoring, and scoped inference controls

- Complete the interactive native meshviz UI, quiescence, inspector, lifecycle, and production packaging.
- Add throughput-aware route selection with recovery/hysteresis through real discovery/rebind paths.
- Implement bounded, scoped public-inference admission using the M4.3 verified principal-capability bridge, independently of GPUI and never keyed by unauthenticated `uname`.
- Register every test, package, flake app, and full-gate leg explicitly.

**Gate:** complete fixture/live UI oracles, collector anti-congestion/quiescence, deterministic route recovery, scoped inference controls, and all named host legs pass.

### M6 — Symmetric integration, stress, and documentation

- Run symmetric x86_64/aarch64 two-node telemetry, three-persona shaping, live re-quota, security-drop isolation, and meshviz gates with defined flake apps.
- Use deterministic `Q >= 2.2` or authenticated drop injection for floor tests; do not assert floor values from `Q = 1.8` interpolation.
- Treat latency/FPS values as measured evidence, not universal TCG guarantees. Optional 12-node minimega/fleet work is a separate venue gate, not an implicit host requirement.
- Run sustained concurrency, malformed input, slot/atlas/memory pressure, reset/fallback/recovery, and repeat affected checks twice.
- Update `HowItWorks.md`, `UNSAFE-AUDIT.md`, and [VERIFICATION.md](VERIFICATION.md) with commits, commands, p50/p95/p99, memory, network budgets, and limitations.

**Gate:** host, packet, QEMU, and optional fleet evidence are recorded separately and all required host/QEMU checks pass at the integrated commit.

### M7 — Authorized physical acceptance

- Exercise available physical network/SMP behavior and Orange Pi CPU/VOP2 presentation separately from QEMU.
- Mali requires a real production display backend or remains explicitly fail-closed. RK3588S has no V3D path.
- Raspberry Pi/V3D work is scope-pending and requires explicit owner approval. Exact Venus pixels require the corresponding transport and physical evidence.
- Multi-board distributed validation requires a second board/approved venue; one board cannot prove it.

**Gate:** every physical claim names its board, backend, commit, scenario, logs, and captures. Otherwise report host/QEMU completion with physical/scope gates pending.

## 9. Completion contract

Do not declare the integrated program complete from component tests alone. Completion requires:

- Race-safe ring and coherent feedback under interleaving/stress tests.
- Compatible versioned RBAC policy and correct quantitative lattice/admin tooling.
- Safe bounded enforcement with exact-once pacing, cancellation, real credit, and live re-quota.
- Strict, stable, authorized R9CS/R9MS reads and complete compound OBIN/volatile/deadline transport.
- Honest four-class reconstruction/provenance and any required coherent-record exactness gate.
- Bounded collector budgets, cancellation, pagination, dynamic lifecycle, and per-target denial handling.
- Complete native meshviz scenes with shared atlas, correct inspector, one presentation, and no idle work.
- Route recovery without priority/isolation bypass or permanent drop poisoning.
- Scoped public-inference controls with no GPUI/display side effects.
- Explicit symmetric gate registration, repeat checks, resource/performance measurements, and separate authorized physical evidence.

The orchestrator returns phase/task status, commit IDs, files changed, conflicts, owner approvals, exact checks and repeat results, evidence class, performance/memory/network measurements, pruned worktrees, and all remaining venue/scope work. No push occurs without explicit owner approval.
