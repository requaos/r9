# Mesh Telemetry, RBAC, R9MS, and Meshviz — Concurrent Execution Matrix

**Status:** proposed; implementation not started
**Authoritative plan:** [mesh-telemetry-implementation-plan.md](mesh-telemetry-implementation-plan.md)
**Single handoff:** [HANDOFF.md](HANDOFF.md)

## 1. Worktree and integration model

Use one isolated integration worktree and at most two worker worktrees, for at most three execution worktrees plus `main`. Many agents may work concurrently inside a worktree only on disjoint files.

| Venue | Suggested directory / branch | Primary ownership |
|---|---|---|
| Integration + specification/config/gates | `/Users/neilskinner/code/r9-wt-mesh-telemetry` / `feat/mesh-telemetry-rbac` | This package, related format specs, `r9-nixcfg`, Nix/package manifests, `xtask`, `gates`, `flake.nix`, merges, evidence, owner stops |
| Kernel/protocol/RBAC | `/Users/neilskinner/code/r9-wt-mesh-kernel` / `feat/mesh-telemetry-kernel` | `ds`, `port`, `sys/src/lib/r9-rbac` and their tests |
| Userland/meshviz | `/Users/neilskinner/code/r9-wt-meshviz` / `feat/meshviz` | meshviz, `r9-gpui`, `r9-9p`, meshsession, r9term-proto, domctl, discover, scoped r9-infer changes, related userland tests |

Before creating a checkout, run `git worktree list --porcelain`. Existing unrelated worktrees count toward the budget and must not be removed or reused without their owner's confirmation. If integration cannot fit, wait. If only integration fits, execute sequentially there.

Workers branch from the integration branch after it contains this package and the current M0 contracts. Do not base workers on an older `main`. No worktree is created per agent, test, phase, or review.

## 2. Concurrency and commit rules

1. No two agents edit the same file. A file listed under one role remains with that role unless the integration lead explicitly transfers ownership between phases.
2. Each worktree has one commit serializer. Concurrent agents do not race `git add` or `git commit`.
3. Shared type/API definitions land and integrate before dependent workers start. Workers rebase/restart only at an integration-approved boundary.
4. RED tests land before implementation, but a knowingly red commit is never represented as an integrated green phase.
5. Every task produces an atomic commit containing its coherent implementation/tests. No AI attribution and no push without explicit owner approval.
6. `port/src` diffs are shown at owner stops before integration. No `port/src` editor is changed mid-phase without an integration review.
7. Existing active rio/GPUI worktrees are checked for overlapping later merges. Do not disturb them; record the conflict and integration order.

## 3. Dependency DAG

```text
M0 frozen contracts / owner approvals / RED vertical slices
  -> M1.0 lead-owned module roots, manifest, frozen stubs, test skeletons
       |
       +--> M1.1 rate ring ----------> M2.1 feedback/GCRA -----------+
       +--> M1.2 versioned RBAC ----> M2.3 nixcfg / M3.4 domctl     |
       +--> M1.3 strict wire -------> M2.2 kernel compound API -----+
       +--> M1.4 fixture meshviz ---> M2.4 GPUI/atlas fixture UI    |
                                                                      |
M2.2 --> M2.5 userland compound + M2.6 export compound/real clock     |
M1.2 --> M3.2 verified export identity/full-u64 metadata              |
M1.1 + M2.6 --> M3.1 authenticated route instrumentation              |
M2.1 + M1.2 + M3.2 --> M3.3 bounded quota core                        |
M1.3 + M2.5 + M2.6 --> M3.5 fixture collector                         |
                                                                      |
M3.1 + M3.3 + M2.6 --> M4.1 deferred export enforcement               |
M3.1 + M2.1 + M4.1 --> M4.2 live R9MS namespace                       |
M3.5 + M4.2 --> M4.3 sealed collector + inference identity bridge     |
M2.4 + M4.3 --> M5.1 production meshviz                               |
M3.1 + M4.2 --> M5.2 route scoring                                    |
M4.3 --> M5.3 scoped public-inference controls                        |
                                                                      |
All M5 + explicit registration --> M6 symmetric/stress/repeat gates   |
M6 --> M7 authorized physical and scope-gated acceptance              |
```

M1.0 lands all registration roots before implementation. The frozen M0 snapshot ABI lets M1.3 proceed concurrently with M1.1. Fixture UI and collector work may then overlap kernel work, but live collector integration waits for the real R9MS service. Route scoring waits for trustworthy telemetry. Export pacing waits for the M0 deferred-reply design and bounded quota core.

## 4. Task matrix

| ID | Role / venue | Exclusive area | Dependencies | Deliverable and gate |
|---|---|---|---|---|
| M0.1 | Integration/spec lead | Unified package, production maps, evidence | None | Sole unified-package editor; record baselines, active worktrees, current OBIN/full-scene behavior, actual mesh/QID/identity paths, and RED vertical slices |
| M0.2 | Policy/spec lead, integration | `decisions/policy.md`, `docs/r9-rbac-stacked-acl-spec.md` | M0.1 | Owner-approved versioned quota envelope, wider evaluation, bindings/lattice, full-u64 live fencing, old-policy compatibility; no occupied `0x05` |
| M0.3 | Telemetry/spec lead, integration | `decisions/telemetry.md`, uniquely named golden ABI fixtures | M0.1 | Flag translation, structured owner kind/system `0xFF`, full policy-generation rule, Q8 nearest rule, strict pagination, four-class provenance/coherent-record decision |
| M0.4 | Concurrency/spec lead, integration | `decisions/concurrency.md`, uniquely named model tests | M0.1 | Ring ABA protocol, cache publication, GCRA oversize/rebase/cancel, deferred exact-once pacing/flush/credit design |
| M0.5 | Userland/spec lead, integration | `decisions/meshviz.md`, uniquely named fixture designs | M0.1 | Actual crate path, sealed probe/authenticated inference identity bridge, collector transport cancellation, coverage-sprite limits, deterministic scene oracle |
| M1.0 | Kernel/userland leads + gate agent | `ds/src/lib.rs`, `port/src/lib.rs`, `meshviz/Cargo.toml`, initial test-registration skeletons | M0 complete | Compile-only module declarations, frozen snapshot stubs, standalone manifest/dependencies, and named test skeletons before implementation |
| M1.1 | Ring agent, kernel | `ds/src/rate_ring.rs`, DS ring tests | M1.0 + M0.3/M0.4 | Race-safe bounded ring, correct fences, recent authenticated drops, warm-up/direction/idle/inflight/min-epoch behavior |
| M1.2 | RBAC agent, kernel | `sys/src/lib/r9-rbac/**` | M1.0 + M0.2 | Versioned profile/binding codecs, wider effective evaluation, quantitative lattice, full-u64 quota-aware live fencing |
| M1.3 | Wire agent, kernel | `port/src/mesh_stats.rs`, `port/tests/mesh_stats.rs` | M1.0 + M0.3 frozen snapshot ABI | Strict 64/96 codecs, text parity, golden malformed/truncation/pagination fixtures; no raw casts |
| M1.4 | UI agent, userland | `meshviz/src/{main,layout,view}.rs`, `meshviz/tests/{layout,view}.rs` | M1.0 + M0.5 | Standalone fixture shell and bounded monochrome coverage recording oracle; no live probe dependency |
| M2.1 | Feedback agent, kernel | `ds/src/gcra.rs`, DS feedback tests | M1.1 + M0.4 | Wide GCRA/curve arithmetic, coherent cache, Q8 helper, cold/drop/jitter boundaries, shared reconstruction function |
| M2.2 | Kernel transport agent, kernel | `port/src/{ras.rs,devmnt.rs}`, `port/src/chan/tlv.rs`, transport tests | M1.3 | Kernel compound format API, soft-mount/deadline propagation, clock conversion and relay deduction; no claim of a complete userland/sealed path yet |
| M2.3 | nixcfg agent, integration | `sys/src/lib/r9-nixcfg/**`, `gates/nixcfg/**`, parity catalogs/`tools/nixcfg-parity/**` | M1.2 | Canonical `mesh.rbac` quota schema, shared quantity parser, registered fixtures, real Nix parity and option/artifact audits |
| M2.4 | GPUI agent, userland | `sys/src/lib/r9-gpui/src/window.rs`, `sys/src/lib/r9-gpui/tests/window_atlas.rs`, `meshviz/tests/coverage_atlas.rs` | M1.4 | Narrow shared-atlas accessor, correct TextPainter/presenter identity, fixture complete-scene pixels and lifetime |
| M2.5 | Probe agent, userland | `r9-9p`, `r9term-proto`, `meshsession` compound transport/tests | M2.2 | Userland compound client/server OBIN and volatility with ASCII control; complete this portion before collector work |
| M2.6 | Export integration agent, kernel | `port/src/{exportfs.rs,aead_loop.rs}` compound/clock portions only | M2.2 | Sealed/kernel compound OBIN, trailing-clunk volatility, real production clock; before route instrumentation or collector completion |
| M3.1 | Route instrumentation agent, kernel | `port/src/{mesh_route.rs,union.rs}`, `port/src/chan/{reliability.rs,transport.rs}`, focused tests | M1.1 + M2.6 real clock | Authenticated RX/TX/RTT/byte-inflight events, exact retirement, recent deadline drops, bounded snapshot hooks; no `mesh.rs` edits |
| M3.2 | Export integration agent, kernel | `port/src/{exportfs.rs,fid.rs}` identity portions only | M1.2 | Verified provider/claims/UID/tier/policy identity, full-u64 FidMeta/FidAction/cache generations and server-side quota metadata; wire StatefulHandle stays eight bytes |
| M3.3 | Quota-core agent, kernel | `port/src/quota_enforcer.rs`, its dedicated tests | M2.1 + M1.2 + M3.2 | Fixed-capacity domain meter, anonymous parent, stable debt, byte/IOPS/FID rollback, pure verdicts, current-window throttle state |
| M3.4 | Domctl agent, userland | `sys/src/libstd_r9/examples/domctl/**` | M1.2 + M2.3 | Topological quota folding, deterministic interning/signing, lossless CST verbs, explain, quota-aware invalidation |
| M3.5 | Collector agent, userland | `meshviz/src/{wire,collector}.rs`, collector tests | M1.3 + M2.5 + M2.6 + M0.5 | Strict pagination, integer budgets, single-flight generation/queued invalidation, active transport cancellation, per-target denial, dynamic lifecycle, actual-byte debt |
| M4.1 | Export integration agent, kernel | `port/src/{exportfs.rs,fid.rs,aead_loop.rs,mesh.rs}` | M3.1 + M3.3 + M2.6 + M0.4 | Real clocks, bounded early admission, deferred exact-once pacing/flush, short-read/credit reconciliation, live debt rebase, no lock-held sleep |
| M4.2 | Export/namespace integration agent, kernel | `port/src/mesh.rs`, namespace tests; codec edits through M1.3 wire owner | M4.1 + M3.1 + M1.3 | Nonconflicting QIDs, stable authorized snapshot, volatile text/binary reads, directory filtering, system/anon identity, current shaping |
| M4.3 | Probe agent, userland | `meshviz/src/probe.rs`, `meshsession`, `r9-9p`, `r9term-proto`, direct-local open support if needed | M4.2 + M3.5 + M2.5 + M2.6 | Extended sealed volatile compound client, active cancellation/close with retransmission/timer suppression, actual wire-byte reporting, live collector, authenticated inference principal-capability bridge |
| M5.1 | UI agent + GPUI agent, userland | Their previously owned UI/GPUI files only | M2.4 + M4.3 | Interactive production meshviz, inspector/provenance, quiescence, lifecycle, complete scenes, one `R9Window::draw_frame` |
| M5.2 | Discovery agent, userland + routing owner kernel | `sys/src/libstd_r9/examples/discover/**`; `port/src/union.rs` by M3.1 owner | M3.1 + M4.2 | Recent-drop recovery, anti-flap route scoring, real rebind/preference integration, preserved priority/isolation |
| M5.3 | Inference guardrail agent, userland | `sys/src/libstd_r9/examples/r9-infer/**` | M1.2 + M4.3 authenticated identity bridge | Bounded scoped session/prompt/token/model/admission controls keyed by verified principal capability, never unauthenticated `uname`; no GPUI/display guardrail leakage |
| M5.4 | Packaging agent, integration | `nix/pkgs/**`, package manifests; `r9-nixcfg/src/pkgs.rs` through M2.3 owner | M5.1 | meshviz package/desktop registration and native x86_64/aarch64 build wiring without duplicate catalogs |
| M5.5 | Gate agent, integration | `xtask/**`, mesh-specific files under `gates/`, `flake.nix`, `nix/gates/**`; `gates/nixcfg` remains M2.3 | Named tests stable | Explicit test files/filters, host legs, symmetric flake apps, full/named gate registration; no missing/zero-test leg |
| M6.1 | Gate agent + integration | Gate files and evidence | M5 all | Symmetric two-node telemetry, three-persona shaping, live re-quota, security-drop isolation, meshviz/quiescence/full-scene QEMU evidence |
| M6.2 | Stress agents in owning venues | New uniquely named stress tests only | M5 all | Ring/cache/meter/slot/atlas/collector pressure, malformed inputs, reset/fallback/recovery, memory and p50/p95/p99 |
| M6.3 | Integration lead | `HowItWorks.md`, `UNSAFE-AUDIT.md`, docs/evidence | M6.1/M6.2 | Actual behavior, exact commits/commands, repeat results, measurements, limitations, no unsupported claims |
| M7.1 | Hardware operator + integration | Physical evidence only | M6 | Authorized network/Orange Pi CPU/VOP2 evidence; real/fail-closed Mali; V3D scope decision; optional second-board/fleet evidence |

M2.6, M3.2, and M4.1 share `exportfs.rs`/`fid.rs` only through one export-role owner across sequential assignments, never concurrent editors. M4.2's service glue does not rewrite M1.3 codecs; any codec change returns to the wire agent.

## 5. High-conflict file ownership

| File/area | Sole editor |
|---|---|
| `ds/src/lib.rs`, `port/src/lib.rs` | Kernel worktree lead; DS ring/feedback agents do not register modules concurrently |
| `ds/src/rate_ring.rs` / `ds/src/gcra.rs` | Ring agent / feedback agent respectively |
| `sys/src/lib/r9-rbac/**` | RBAC agent |
| `port/src/mesh_stats.rs` and its codec tests | Wire agent; namespace service glue is reviewed against this API |
| `port/src/exportfs.rs`, `fid.rs`, `aead_loop.rs` | Export integration agent for sequential M2.6, M3.2, and M4.1 assignments |
| `port/src/mesh.rs` | Export/namespace integration agent |
| `port/src/devmnt.rs`, `ras.rs`, `chan/tlv.rs` | Kernel transport agent |
| `port/src/mesh_route.rs`, `chan/{reliability,transport}.rs`, `union.rs` | Route instrumentation/routing agent |
| `port/src/quota_enforcer.rs` | Quota-core agent |
| `meshviz/Cargo.toml` | Userland worktree lead |
| `meshviz/src/{main,layout,view}.rs` | UI agent |
| `meshviz/src/{wire,collector}.rs` | Collector agent |
| `meshviz/src/probe.rs`, `meshsession`, `r9-9p`, `r9term-proto` | Probe agent |
| `sys/src/lib/r9-gpui/src/window.rs` and focused tests | GPUI agent |
| `sys/src/libstd_r9/examples/domctl/**` | Domctl agent |
| `sys/src/libstd_r9/examples/discover/**` | Discovery agent |
| `sys/src/libstd_r9/examples/r9-infer/**` | Inference guardrail agent |
| `sys/src/lib/r9-nixcfg/**`, `gates/nixcfg/**`, `tools/nixcfg-parity/**` | nixcfg agent |
| `nix/pkgs/**` | Packaging agent |
| `xtask/**`, ornament/mesh-specific `gates/**`, `flake.nix`, `nix/gates/**` | Gate agent |
| Unified package docs, `HowItWorks.md`, `UNSAFE-AUDIT.md`, evidence | Integration/spec lead |
| `docs/r9-rbac-stacked-acl-spec.md` | M0.2 policy/spec lead only; integration reviews and merges but does not co-edit |
| `decisions/policy.md`, `decisions/telemetry.md`, `decisions/concurrency.md`, `decisions/meshviz.md` | Respective M0.2/M0.3/M0.4/M0.5 agents only; integration lead merges decisions |

A required edit outside these boundaries is a stop-and-reconcile decision, not incidental work. In particular, no agent may opportunistically edit `exportfs.rs`, `aead_loop.rs`, `mesh.rs`, or `flake.nix` to make a local test compile.

## 6. Integration protocol per phase

1. Verify dependencies, active ownership, clean baseline, and worktree budget.
2. Land RED tests and a small end-to-end tracer before broad implementation.
3. Run focused tests in the owning worktree and fix defects there.
4. Integrate atomic commits in DAG order into the isolated integration branch.
5. Rerun the phase oracle at the integrated commit; earlier worker success is not integration evidence.
6. Record exact commits, commands, results, evidence class, memory/performance/network measurements, and limitations in `VERIFICATION.md`.
7. Run the complete affected set twice after final integration without adding worktrees.
8. Remove a worker only when clean and its commits remain reachable from a branch; keep branches until owner acceptance.

## 7. Artifact and log budget

- Use small synthetic policy, wire, packet, graph, and inference fixtures. Do not download model weights for guardrail tests.
- Keep raw logs under `target/gates/mesh-telemetry/` and prune superseded logs after recording concise results.
- Reuse existing QEMU images/fonts/fixtures. Do not duplicate large assets per agent or worktree.
- Do not run global Nix garbage collection, clean unrelated targets, or prune other workstreams.
- Keep at most the three approved execution worktrees and remove completed workers promptly.

## 8. Owner approvals and stop conditions

Stop and report instead of improvising when:

- the versioned RBAC envelope/coherent feedback negotiation lacks owner approval;
- `port/src` diffs are ready for owner review, or a display/driver/syscall change appears necessary;
- deferred pacing cannot preserve control progress and exact-once replies;
- exact live four-class reconstruction is requested without coherent feedback inputs;
- a real provider/owner identity cannot be represented without collision;
- the worktree budget would be exceeded or another active rendering workstream must be disturbed;
- a new GPUI path primitive/private presenter appears necessary instead of bounded coverage sprites;
- production Mali/Venus/V3D physical success would be inferred from mocks;
- Raspberry Pi or a second physical board would be required without explicit scope/venue approval;
- public-inference controls would affect GPUI presentation or require model downloads on the host;
- a test would be silently omitted because it is absent from explicit xtask/flake/catalog registration.
