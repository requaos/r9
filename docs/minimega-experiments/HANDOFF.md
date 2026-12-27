# Orchestrator Handoff — Unified Minimega Experiment Harness

You are the orchestration and integration lead for the unified minimega experiment program in:

```text
/Users/neilskinner/code/r9
```

Execute the approved package in `docs/minimega-experiments/`; do not replace it with a new architecture, a collection of subsystem-local scripts, or the private NDJSON transport.

## Read first

1. `docs/minimega-experiments/README.md` — authoritative scope, locked decisions, baseline, target tree, and Nix interface.
2. `docs/minimega-experiments/EXPERIMENTS.md` — all 67 accepted scenario IDs, functional oracles, suites, source references, and retired/duplicate definitions.
3. `docs/minimega-experiments/EXECUTION.md` — dependency DAG, task matrix, exclusive file ownership, integration order, and stop conditions.
4. `docs/minimega-experiments/VERIFICATION.md` — evidence classes, acceptance matrix, negative checks, and phase ledger.
5. `sys/src/libstd_r9/examples/r9-cc/` and `port/src/devvirtioport.rs` — reusable responder/staging logic and VirtIO port integration; current MMCC/NDJSON is private, not native minimega `cc`.
6. Minimega commit `3284a63ba8f1486c46a88be06f8abb3fc7d15d53`, especially `cmd/miniccc/dial.go` and `internal/ron/{message,command,file,server}.go` — the pinned native RON/gob contract.
7. `nix/launch/{plan.nix,image.nix,r9-vm.sh}`, `nix/pkgs/`, and `flake.nix` — existing artifact planner, image supply, and app-generation seams.
8. `tools/minimega-arm64/`, `tools/perm-suites/cluster_topology.mm`, and `gates/mig/mig_orchestrator.py` — venue provisioning, draft topology data, and reusable readiness/background patterns only.
9. The source documents cited for your currently assigned experiments, plus `.planning/PROJECT.md` and `UNSAFE-AUDIT.md` for owner and safety rules.

The source excerpts are not paste-ready. Current code and this package override obsolete paths, contradictory assertions, incomplete drivers, and prose gate counts.

## Repository and isolated integration venue

Use:

```text
Integration: /Users/neilskinner/code/r9-wt-minimega-experiments
Branch:      feat/minimega-experiments

CC worker:   /Users/neilskinner/code/r9-wt-minimega-cc
Branch:      feat/minimega-cc

Scenario:    /Users/neilskinner/code/r9-wt-minimega-scenarios
Branch:      feat/minimega-scenarios
```

`main` is read-only for this execution. Before creating anything:

1. Run `git worktree list --porcelain` and `git status --short` in the source repository.
2. Respect at most three execution worktrees plus `main`, including integration. Existing unrelated worktrees count; never remove or reuse them without explicit owner confirmation.
3. Create integration from an owner-approved base containing `docs/minimega-experiments/`. Do not copy unrelated dirty files or a whole working tree.
4. Make integration the session working directory. Create workers only when dispatched and base them on the current integration branch after M1 contracts land.
5. If integration cannot fit, wait. If only integration fits, execute sequentially there. Do not create per-agent, per-suite, or per-phase worktrees.

## Non-negotiable requirements

- Implement **native minimega `cc`**: RON handshake, Go-gob messages, native command IDs/argv/background/kill, heartbeat/client metadata, chunked file send/recv, response reporting, and reconnect. Existing private NDJSON/MMCC remains only for standalone QEMU.
- Prove native interoperability against actual pinned minimega before broad scenario conversion. Self-consistent private codec tests are insufficient.
- Use one canonical 13-node superset and minimal per-experiment node subsets. Keep a named 12-node compatibility profile only where required.
- Generate final `.mm` files from the existing Nix launch/image planner. Use native backchannel, unique per-node writable disks, and per-run namespaces. Never run global `clear all`.
- Keep every experiment definition under `gates/minimega/experiments/`; all registry/suite edits go through the integration registry owner. Subsystem documents link to IDs rather than defining parallel drivers.
- Generate individual, 2x, suite, suite-2x, and plan/dry-run Nix apps plus the `mm` router/list/doctor. Empty suites, unknown members, duplicate IDs, missing apps, and unsupported selections fail closed.
- Functional correctness blocks; original timing/FPS/throughput targets are separate benchmarks until a venue budget is approved.
- Both native target architectures are required across the venue matrix. Do not claim cross-architecture execution from an incompatible host.
- Missing `/dev/vm/clone`, Venus, native `cc`, packet capture, or another required capability fails by name. No required leg is silently skipped.
- Current explicit-deny team behavior is authoritative. Group leadership uses signed RBAC mutation and non-leader `Eperm`. `pair_lm = 0x0040`; `pair_ab = 0x0004`.
- M8 requires all eight scenarios and every leg: both C2 targets, actual paused C3 rollback, C4 and C6 drivers, mandatory C7, and both C1 PCAP verifications.
- Discovery alternate recovery uses a real secondary route. Dead/reap and roaming/rebind are explicit experiments.
- `roadssrv` has three compound experiments, not five invented standalone tests. `domctl-rbac` follows the seven current host tests.
- Preserve safe Rust and existing syscall/wire contracts. No new `unsafe`, syscall, driver, production format, or `port/src` change without the required owner review.
- Use small synthetic fixtures and no production model downloads. Keep generated secrets and writable disks out of uploaded evidence.
- Atomic commits have no AI attribution. Do not push without explicit owner approval or clean unrelated files/worktrees/Nix stores.

## Execution model

Use integration plus at most two workers. Many subagents may run concurrently inside them only with exclusive file ownership and one commit serializer per worktree.

| Venue | Ownership |
|---|---|
| Integration | This package, registry/suites/retired definitions, host runner, evidence, `apps.nix`, `flake.nix`, CI, merges, owner stops |
| CC/images worker | `r9-cc`, `experiments/control/**`, assigned launch backend/image files, native protocol tests, `dev_vport` integration after owner review |
| Scenario worker | Non-control `gates/minimega/experiments/**`, `guest/**`, and assigned fixtures, with disjoint suite directories |

The registry/schema agent is the sole editor of registry and suite membership; the integration lead reviews and merges without co-editing. The guest API and shared fixture contracts land before experiment agents start. No experiment agent edits shared runner/API files or another suite's directories.

## Dependency order

```text
M1.1–M1.8 registry/schemas + RON/gob + native commands + host runner
   + topology/images + Nix generator + doctor/evidence
  -> M2.1 native cc smoke on both targets ────────────────┐
M1.3 native commands -> M1.9 frozen guest/fixture API ───┤
                                                          v
                              M2.2 perm.pair-share and M2.3 disc.relay-flood concurrently
                                                          |
                              M2.4 integrated 2x GREEN owner gate
  -> M3 concurrent permissions/discovery/cpusrv/domctl/roadssrv
  -> M4 migration/GPUI/VM/inference/fleet/telemetry
  -> M5 all-app and live matrix validation
  -> M6 repeat acceptance, documentation, and pruning
```

M1 components proceed concurrently within their ownership boundaries. M2.1 blocks all live scenario claims. M2.2 and M2.3 are independent implementation tracks after M2.1 and the guest/API freeze; their live attempts are serialized by venue. Together they prove two topology shapes before broad conversion. M3 suite agents are concurrent. M4 implementation is concurrent, but scarce live venues execute serially.

## Phase instructions

### M1 — Contracts and infrastructure

- Encode the complete catalog and publish versioned result, runner CLI, and rendered-plan schemas; validate IDs, suites, source refs, architectures, capabilities, dependencies, and app-name collisions.
- Derive the native protocol contract directly from pinned minimega commit `3284a63ba8f1486c46a88be06f8abb3fc7d15d53`; implement safe-Rust RON/gob and native command/file/response handling while preserving private QEMU protocols separately.
- Build the host native-`vm-cc` runner against the frozen runner/result schemas, with response correlation, timeout/cancel, background polling, file/result retrieval, and structured verdicts.
- Implement LaunchPlan→minimega rendering, native backchannel, unique disks, namespace lifecycle, and reproducible role images containing `dev_vport`, `r9-cc`, writable `/tmp`, and `services.ccAgent.enable="always"`.
- Generate lazy individual/suite/2x/plan apps against the frozen invocation schema and implement doctor/evidence/cleanup.
- Assign the scenario-side guest/fixture API agent to publish and freeze `gates/minimega/{guest,fixtures/common}/**`, result bindings, examples, and `tests/guest/**` before either vertical driver starts.

### M2 — Blocking vertical slices

- Run `control.native-cc` twice on both native targets, including binary/large transfer, exec/background/kill/reconnect, and response retrieval.
- Run `perm.pair-share` twice on both targets through native `vm cc` and real mesh-backed 9P assertions.
- Run `disc.relay-flood` twice on both targets using the four-node topology.
- Review integrated evidence, cleanup, negative paths, and `port/src` diffs with the owner before broad conversion.

### M3 — Core scenarios

Dispatch disjoint suite agents for sharing/leases, federation/authority, messaging/isolation, discovery, cpusrv/domctl, and roadssrv. Each returns atomic implementation/tests commits for its pre-registered IDs. Integrate in DAG order, evaluate every app/plan, and run affected live suites serially twice.

### M4 — Advanced scenarios

Dispatch process migration, GPU/inference, VM, GPUI, fleet, and telemetry agents only after their production dependencies and venue capabilities are named. Record production blockers honestly; never turn them into passes. Implementation is concurrent, live venue use is serialized.

### M5/M6 — Matrix and closeout

- Validate every individual/2x/suite/plan app and every nonempty selection.
- Run supported functional experiments twice on each native target and aggregate every failure.
- Report specification benchmarks separately with venue identity and percentiles.
- Independently review protocol authenticity, result integrity, cleanup, fault injection, and umbrella pass claims.
- Replace scattered example orchestrators with registry links, update actual documentation/evidence, and prune completed workers/artifacts safely.

## Verification protocol

For every phase:

1. Confirm dependencies, ownership, clean baseline, and worktree budget.
2. Commit RED tests and a minimal end-to-end tracer before broad implementation.
3. Run focused worker tests, integrate atomically, and rerun the phase oracle at the integrated commit.
4. Evaluate every generated app and rendered plan; missing files, empty filters, and missing apps fail.
5. Run affected live experiments serially from clean namespaces and retain per-attempt evidence.
6. Run the complete affected acceptance set twice after final integration.
7. Record exact commits, commands, target/venue, attempts, results, measurements, and limitations in `VERIFICATION.md`.
8. Update `HowItWorks.md` and `UNSAFE-AUDIT.md` as behavior lands; intended unsafe delta is zero.
9. Before worktree removal, require clean status and reachable branch commits. Never delete unrelated branches/workstreams.
10. Stop for owner approval before unapproved format/port/syscall/driver/scope changes or any push.

## Completion evidence

Do not declare completion until all applicable items are demonstrated:

- Native `cc` smoke is GREEN twice on both architectures.
- Every accepted experiment is defined once and exposed through individual and suite Nix apps.
- Every supported functional experiment is GREEN twice on each native target, or has an explicit owner-approved production blocker without a pass claim.
- No empty selection, unsupported skip, missing app, or unexecuted required leg contributes to GREEN.
- M8 and discovery satisfy every specially named missing-leg requirement.
- Every suite aggregates failures and retains per-member evidence.
- Benchmark results are separate and venue-identified.
- Scattered drivers are replaced by canonical registry links.
- Documentation/evidence are accurate and completed workers/artifacts are pruned.

Return a final report containing:

- M1–M6 and task status with atomic commit IDs.
- Files changed, integration conflicts, and owner approvals.
- Exact commands, targets, venues, and repeat results.
- Native `cc`, functional minimega, and benchmark evidence kept separate.
- Worktrees pruned and artifact/log status.
- Remaining production, capability, venue, or deliberately deferred work.

## Start now

Inspect the source tree and worktree budget, establish the isolated integration worktree from a base containing this package, and record the M1 baseline. Dispatch only the non-overlapping M1 tracks first: registry/result/runner/plan schemas, RON/gob codec, topology/image backend, host runner/Nix/evidence, and the scenario-side guest/fixture API. Do not dispatch broad experiment drivers until native `cc` and the two vertical slices are integrated and GREEN twice on both architectures. Keep all edits out of `main` and do not push without explicit owner approval.
