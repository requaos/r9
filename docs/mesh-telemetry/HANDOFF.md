# Single Orchestrator Handoff — Mesh Telemetry, RBAC, R9MS, and Meshviz

You are the orchestration and integration lead for one unified implementation program covering lock-free mesh telemetry, RBAC feedback/congestion control, the R9MS record and four-class inspector, and native `meshviz`. Execute all tracks through this prompt and the linked plan; do not split them into incompatible independent rewrites.

## Repository and isolated integration venue

Source repository:

```text
/Users/neilskinner/code/r9
```

Use this isolated integration worktree and branch:

```text
/Users/neilskinner/code/r9-wt-mesh-telemetry
feat/mesh-telemetry-rbac
```

`main` is read-only for this execution. Before creating anything:

1. Run `git worktree list --porcelain` and `git status --short` in the source repository.
2. Respect at most three execution worktrees plus `main`, including this integration checkout. Existing unrelated worktrees count; never remove or reuse them without explicit owner confirmation.
3. Create the integration worktree from the owner-approved base ref. Prefer a ref containing `docs/mesh-telemetry/`. If the package is uncommitted, bootstrap by copying only that documentation directory, inspect it, and make one planning-only commit before dispatching workers. Never copy unrelated dirty files or a whole working tree.
4. Make the isolated integration worktree the session's working directory. All edits, builds, commits, and merges occur there or in the two approved workers.

Suggested workers, created only when dispatched and within budget:

```text
/Users/neilskinner/code/r9-wt-mesh-kernel
feat/mesh-telemetry-kernel

/Users/neilskinner/code/r9-wt-meshviz
feat/meshviz
```

Base workers on the current integration branch after M0 contracts land. If integration cannot fit, wait. If only integration fits, execute sequentially there. Do not create per-agent or per-phase worktrees.

## Read first

1. `docs/mesh-telemetry/mesh-telemetry-implementation-plan.md` — authoritative unified architecture, M0 corrections, component contracts, and phases.
2. `docs/mesh-telemetry/EXECUTION.md` — normative dependency DAG, 33 tasks, exclusive file ownership, integration protocol, and stop conditions.
3. `docs/mesh-telemetry/VERIFICATION.md` — evidence classes, acceptance matrix, exact harness commands, and phase ledger.
4. The three subsystem references in `docs/mesh-telemetry/`:
   - `Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md`
   - `Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md`
   - `Plan r9 R9MS Telemetry Record & Four-Class RBAC Multiplier Exposition.md`
5. `docs/r9-rbac-stacked-acl-spec.md`, `docs/r9-roads-federated-identity-spec.md`, `.planning/rfc-9p2000-aead.md`, and `.planning/PROJECT.md` — signed format, identity, transport, and scope constraints.
6. `docs/rio-gpui-full-scene/{README,EXECUTION,VERIFICATION,PRODUCTION-WIRING}.md` — integrated full-scene prerequisites and evidence boundaries.
7. `ds/src/{lib.rs,slab.rs}`, `sys/src/lib/r9-rbac/src/lib.rs`, and `port/src/{mesh.rs,mesh_route.rs,exportfs.rs,fid.rs,devmnt.rs,aead_loop.rs,ras.rs,union.rs}` — actual core integration points.
8. `sys/src/libstd_r9/examples/{domctl,discover,meshsession,r9-9p,r9-infer}/`, `sys/src/lib/r9-gpui/src/{window.rs,text.rs,scene.rs,frame.rs}`, and existing native application examples.
9. `xtask/src/{gate.rs,test9p.rs,testuser.rs,std_build.rs}`, `flake.nix`, `gates/`, and `nix/pkgs/` — explicit registration requirements.
10. `UNSAFE-AUDIT.md` and `HowItWorks.md` — safety and documentation contracts.

The subsystem excerpts are not paste-ready. Current code and the unified M0 contract override their obsolete paths and APIs.

## Non-negotiable requirements

- Native meshviz target is `sys/src/libstd_r9/examples/meshviz/`; no `sys/src/cmd`, `gpui-pre`, `gpui-kit`, upstream `Application`, `PathBuilder`, or `r9_gpui::fs_aead` dependency.
- Existing `O_BINARY`/`OpenFormat` is the only open-format mechanism. Complete it through `Tcompound`; do not add `OMODE_BINARY` or force ASCII in compound telemetry.
- No new syscall, 9P envelope break, raw transmutation, unsafe block, proprietary artifact, vendor runtime, certificate churn, or unbounded allocation.
- Only authenticated events affect congestion. MAC/replay/route-header attacks remain separate security telemetry and cannot force class throttling.
- R9RBAC01 remains decodable. Quota profiles require an owner-approved new version; section `0x05` is occupied, and current allow/guard fields cannot be replaced by a lossy 32-bit payload.
- Preserve verified provider/claims/UID/tier/policy identity. Keep the eight-byte wire `StatefulHandle` unchanged; quota metadata lives server-side.
- Anonymous fairness children share one aggregate parent meter. No quota/path/policy/slot change resets debt or multiplies allowance.
- GCRA uses wide checked arithmetic and explicit oversize/zero/unlimited/cancel/rebase/reset semantics. CAS retry is lock-free, not wait-free.
- Cached feedback publishes one coherent generation. Ring writers cannot contaminate recycled buckets, and snapshot coherence claims match the actual protocol.
- Pacing never sleeps under the export session lock. Deferred work has bounded exact-once replies, `Tflush` cancellation, teardown cleanup, deadline rebasing, and control progress.
- Replacement `EXT_STREAM_PRIO` equals installed stream credit. Zero rate/burst gives no credit; short reads and failed charges reconcile exactly.
- R9CS and R9MS flags use typed translation. System owner uses `auth_tier = 0xFF`, actual anonymous remains `0xFFFF_FFFF`, and no real/federated UID becomes a sentinel.
- Q8 uses the plan's nearest/ties-up encoding. It is lossy and never inverted to invent Member/Roads values or exact FP10 state.
- Four-class values come from shared raw-metric curves and per-reporter drop history, with authoritative Anon anchor and explicit provenance. Bit-exact live reconstruction requires the approved coherent feedback record.
- Policy generation remains authoritative `u64` through evaluators, `HandlePermit`, `FidMeta`/`FidAction`, leases, caches, and invalidation; R9MS v1 checks its narrower wire encoding and never truncates silently. Test across `u32::MAX` and `2^32`.
- R9MS reads are strict, volatile, unpadded, RBAC-filtered, record-aligned, pagination-consistent, and text-equivalent. Unauthorized directories do not leak topology.
- Collector work is bounded single-flight with actual-byte debt, first-probe/resume budget compliance, dynamic lifecycle, and per-target denial handling. Quiescence invalidates queued work and actively closes in-flight transport with retransmission/timer suppression; zero telemetry emissions are measured after cancellation acknowledgement within 250 ms, not from local generation invalidation.
- Meshviz uses bounded monochrome coverage sprites and a shared presenter atlas. Every scheduled frame emits a complete ordered scene and calls `R9Window::draw_frame` once; idle frames do nothing.
- Damage/telemetry time never drives partial painting, upload, `present_damage`, partial `show`, direct flips, or vsync. Meshviz never calls rio private `Native::present`.
- Route scoring uses recent authenticated drops and preserves explicit union priority/isolation with recovery/hysteresis.
- Public-inference admission is bounded and scoped to remote `/mnt/llm`/exported GPU service. The probe agent supplies an authenticated principal-capability bridge from sealed transport; ownership/model control never uses unauthenticated `uname`. It never affects GPUI/display and never downloads model weights for tests.
- Host, device/packet, QEMU, fleet, and physical evidence remain separate. Mali stays fail-closed without a real backend; RK3588S has no V3D; Raspberry Pi requires explicit owner scope approval; one board cannot prove multi-board behavior.
- Every test is registered explicitly in the applicable manifest/xtask/catalog/flake list. No zero-test or missing-app leg is accepted.
- Atomic commits have no AI attribution. Show `port/src` diffs at owner stops. Do not push without explicit owner approval or clean unrelated files/worktrees/Nix stores.

## Execution model

Use the integration worktree plus at most two workers. Many subagents may run concurrently inside them only with exclusive file ownership and one commit serializer per worktree.

| Venue | Ownership |
|---|---|
| Isolated integration | Spec/package/docs, `r9-nixcfg`, parity fixtures/catalogs, Nix/package manifests, `xtask`, gates, `flake.nix`, merges, evidence, owner stops |
| Kernel worker | `ds`, `port`, `sys/src/lib/r9-rbac`, ring/feedback/wire/transport/route/quota/export/namespace tests |
| Userland worker | meshviz, `r9-gpui`, `r9-9p`, meshsession, r9term-proto, domctl, discover, scoped r9-infer, userland tests |

High-conflict files have sole owners in `EXECUTION.md`: one export agent owns `exportfs.rs`/`fid.rs`/`aead_loop.rs` for both identity and enforcement; one namespace owner handles `mesh.rs`; transport, wire, route, collector, UI, GPUI, domctl, config, and gate agents do not edit one another's files. The integration lead alone edits the unified package, while M0.2 alone edits `docs/r9-rbac-stacked-acl-spec.md`; integration reviews and merges without co-editing it.

## Dependency order

```text
M0 frozen contracts / owner approvals / RED vertical slices
  -> M1.0 lead-owned module roots + manifest + frozen stubs + test skeletons
  -> M1 rate ring + versioned RBAC + strict wire + fixture meshviz
  -> M2 feedback/GCRA + M2.2 kernel API + M2.5 userland compound + M2.6 export compound/clock + nixcfg + GPUI fixtures
  -> M3 authenticated instrumentation + full-u64 verified identity + quota core + domctl + collector
  -> M4 deferred export enforcement + live R9MS namespace + sealed collector/inference identity bridge
  -> M5 production meshviz + route scoring + scoped inference + packaging/gates
  -> M6 symmetric integration + stress + repeat checks + documentation
  -> M7 authorized physical/scope-gated acceptance
```

M0 blocks all production implementation. Fixture meshviz and policy work can overlap ring work after M0. Live collector integration waits for the real service. Export pacing waits for the deferred design and quota core. Route scoring waits for trustworthy telemetry.

## Phase instructions

### M0 — Freeze contracts

- Record actual baselines, worktrees, OBIN/full-scene behavior, mesh/QIDs, identity, and test maps.
- Obtain owner approval for the versioned RBAC format, coherent feedback negotiation, and `port/src` direction.
- Freeze Q8, structured owner identity, drop windows, strict pagination, four-class provenance, and full-u64 policy generation across evaluator/handle/fid/lease/cache fencing; amend the old low-32-bit specification.
- Freeze ring ABA/fence, cache publication, GCRA/cancel/rebase, deferred pacing/flush/credit, collector, and coverage-sprite contracts.
- Freeze the sealed collector transport-cancellation contract and authenticated principal-capability bridge to inference, with fail-closed behavior and no `uname` identity.
- Keep the integration/spec lead as sole unified-package editor. M0.2–M0.5 agents write only their uniquely named `decisions/` documents and named fixtures/models, except that M0.2 also exclusively edits `docs/r9-rbac-stacked-acl-spec.md`; integration reviews and merges that spec without co-editing it.
- Add RED golden/interleaving/full-scene vertical slices. No production implementation starts before this gate.

### M1 — Lead scaffolding, independent primitives, and fixture slices

First land M1.0 compile-only `ds`/`port` module declarations, frozen snapshot stubs, standalone meshviz manifest/dependencies, and named test skeletons. Then dispatch concurrently, with M1.3 using the frozen M0 snapshot ABI rather than waiting for full ring implementation:

- Race-safe ring with deterministic ABA and window/lifecycle tests.
- Versioned r9-rbac records/evaluator/lattice/live fencing.
- Strict R9CS/R9MS codecs and golden malformed/pagination vectors.
- Standalone meshviz fixture shell and bounded monochrome coverage recording oracle.

### M2 — Feedback, transport, configuration, and fixture UI

Dispatch after the relevant M1 API:

- Shared fixed-point feedback/GCRA and coherent publication.
- Ordered compound transport: M2.2 kernel format/deadline API, M2.5 userland client/server, and M2.6 sealed export/trailing-clunk volatility plus real production clock. Do not declare transport complete before all three land.
- Canonical `mesh.rbac` nixcfg schema, shared quantity parser, registered parity fixtures/audits.
- Narrow `R9Window` shared-atlas accessor and fixture complete-scene/oracle integration.

### M3 — Instrumentation, identity, quota, admin, and collector

- Instrument authenticated RX/TX/RTT/inflight/deadline events and bounded slot lifetime.
- Preserve verified session identity, full-u64 FidMeta/FidAction/lease/cache generations, and server-only quota metadata.
- Implement bounded principal/domain meters with anonymous parent and stable debt.
- Finish domctl compiler/CST/signing/explain/live invalidation.
- Implement strict collector pagination, integer budgets, queued generation invalidation, active transport cancellation, denial, and dynamic lifecycle against fixtures.

### M4 — Enforcement, service, and live probe

- Through the single export owner, add real clocks, early admission, deferred exact-once pacing/flush, short reads, replacement credit, and live re-quota.
- Add stable authorized R9MS snapshots, nonconflicting QIDs, volatile text/binary reads, and directory filtering.
- Implement the extended sealed probe client, active cancellation/close with retransmission/timer suppression, live collector, and authenticated inference principal-capability bridge only after service/transport gates pass.

### M5 — Production consumers and registration

- Complete interactive meshviz, inspector/provenance, quiescence, lifecycle, and one-window presentation.
- Add route scoring/recovery through real discovery/rebind paths.
- Implement bounded scoped public-inference controls with synthetic fixtures only.
- Register packages, native builds, every test/filter, symmetric flake apps, and full/named gates explicitly.

### M6 — Integration and hardening

- Run symmetric x86_64/aarch64 two-node telemetry, three-persona shaping, live re-quota, security-flood isolation, collector, and meshviz gates.
- Use `Q >= 2.2` or authenticated drops for floor tests; do not expect floor values from `Q = 1.8` interpolation.
- Stress ring/cache/meter/slot/atlas/collector memory, malformed floods, fallback/recovery, and reset.
- Measure network budgets and p50/p95/p99 without universal TCG latency/FPS claims.
- Run affected checks twice, update docs/evidence, and prune completed workers safely.

### M7 — Authorized physical evidence

- Exercise approved physical network/SMP and Orange Pi CPU/VOP2 scenarios.
- Use Mali only through a real display backend or record fail-closed status. Do not attribute V3D to RK3588S.
- Keep Raspberry Pi/V3D scope-pending without explicit owner approval. Multi-board, fleet, and exact Venus claims need their actual venues.
- Otherwise finish with “host/QEMU complete; physical/scope gates pending.”

## Verification protocol

For every phase:

1. Confirm DAG dependencies and exclusive ownership. Commit RED tests and a minimal vertical tracer first.
2. Run focused worker tests, integrate atomically, and rerun the phase oracle at the integrated commit.
3. Use the command list in `VERIFICATION.md`; run the complete affected set twice after final integration.
4. For nixcfg changes, run `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` and `cargo run --manifest-path tools/nixcfg-parity/Cargo.toml` from the repository root with registered catalogs.
5. Register port tests in `xtask/src/test9p.rs`, user/integration suites deliberately, and QEMU apps in `flake.nix` plus the intended gate list. Missing files, empty filters, and missing apps fail.
6. Record exact commits, commands, results, evidence class, memory/performance/network measurements, and limitations in `VERIFICATION.md`.
7. Update `HowItWorks.md` and `UNSAFE-AUDIT.md` as behavior lands; intended unsafe delta is zero.
8. Keep logs under `target/gates/mesh-telemetry/` and prune superseded logs. Use synthetic fixtures; no model downloads or duplicate large assets.
9. Before worktree removal, require clean status and reachable branch commits. Never delete unrelated branches/workstreams.
10. Stop for owner approval before unapproved format/port/syscall/driver/scope changes or any push.

## Completion evidence

Do not declare completion until all applicable items are demonstrated:

- Race-safe ring, coherent feedback, strict wire/transport, and stable authorized R9MS snapshots.
- Compatible versioned RBAC, correct quantitative lattice/admin, full-u64 evaluator/handle/fid/lease/cache generations, bounded identity/meters, safe deferred enforcement, real credit, and live re-quota.
- Honest four-class reconstruction/provenance and any required coherent-record exactness gate.
- Collector first/resume budgets, single flight, strict pagination, dynamic removal, per-target denial, and immediate quiescence cancellation.
- Complete coverage-sprite scenes with shared atlas, full inspector, deterministic oracle output, idle skip, and one presentation.
- Route recovery without priority/isolation bypass and scoped inference controls without GPUI/display side effects.
- Explicit symmetric registration, repeat checks, resource/performance/network measurements, and separate authorized physical evidence.
- Documentation/evidence are accurate and completed workers/logs are pruned.

Return a final report containing:

- M0–M7 and task status with atomic commit IDs.
- Files changed, integration conflicts, and owner approvals.
- Exact tests and repeat results.
- H/D/Q/F/P evidence, resource/memory/performance/network measurements.
- Worktrees pruned and artifact/log status.
- Remaining physical, scope, venue, or deliberately deferred work.

## Start now

Inspect the source tree and worktree budget, establish the isolated integration worktree using the base/bootstrap rule above, read the unified plan and ownership matrix, and record the M0 baseline. Dispatch only the four non-overlapping M0 contract tracks: policy format, telemetry/R9MS, concurrency/pacing, and meshviz/probe/rendering ABI. Do not start production code until M0 is integrated and approved. Then execute the DAG with concurrent workers and integrated oracles. Keep all edits out of `main` and do not push without explicit owner approval.
