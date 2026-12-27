# Unified Minimega Experiments — Concurrent Execution Matrix

**Status:** approved execution design; implementation not started
**Architecture:** [README.md](README.md)
**Scenario assignments:** [EXPERIMENTS.md](EXPERIMENTS.md)

## 1. Worktree and integration model

Use one isolated integration worktree and at most two worker worktrees, for at most three execution worktrees plus `main`. Multiple subagents may execute concurrently inside a worktree only on disjoint files and through one commit serializer.

| Venue | Suggested directory / branch | Primary ownership |
|---|---|---|
| Integration, registry, host runner, Nix, evidence | `/Users/neilskinner/code/r9-wt-minimega-experiments` / `feat/minimega-experiments` | This package, `gates/minimega/{registry.nix,suites.nix,retired.nix,schema,apps.nix,runner,tests}`, `flake.nix`, CI, merges, evidence, owner stops |
| Native `cc`, launch backend, images | `/Users/neilskinner/code/r9-wt-minimega-cc` / `feat/minimega-cc` | `sys/src/libstd_r9/examples/r9-cc/**`, `gates/minimega/experiments/control/**`, assigned `nix/launch/**` backend files, image profiles, `dev_vport` integration, native protocol tests |
| Experiment drivers and fixtures | `/Users/neilskinner/code/r9-wt-minimega-scenarios` / `feat/minimega-scenarios` | `gates/minimega/experiments/{permissions,discovery,migration,cpusrv,domctl-rbac,roadssrv,gpui,fleet,vm,inference,telemetry}/**`, `gates/minimega/{guest,fixtures}/**`, `gates/minimega/tests/guest/**`, suite-specific guest/host drivers |

Before creating a checkout, run `git worktree list --porcelain` and `git status --short`. Existing unrelated worktrees count toward the budget and must not be removed or reused without owner confirmation. Workers branch from the integration branch after it contains this package and the current M1 contracts. Do not create per-agent, per-suite, or per-phase worktrees.

## 2. Concurrency and commit rules

1. No two agents edit the same file. Ownership transfers happen only at an integration boundary.
2. Each worktree has one commit serializer. Agents never race `git add` or `git commit`.
3. Shared schemas, guest APIs, fixture interfaces, and result formats land before dependent drivers start.
4. The registry/schema agent is the sole editor of registry and suite definitions. The integration lead reviews and merges without co-editing them. Experiment agents return their assigned pre-registered IDs; they do not append entries ad hoc.
5. RED protocol tests and a minimal live tracer land before broad implementation. A RED commit is never represented as integrated GREEN.
6. Every task produces an atomic implementation/tests commit. No AI attribution and no push without explicit owner approval.
7. `port/src` changes require an owner diff stop before integration. No new syscall or unapproved driver change is incidental harness work.
8. A required edit outside an agent's ownership is a stop-and-reconcile decision, not a drive-by edit.
9. Live suites are serial until per-run namespaces, network isolation, and resource budgets are proven. Agent concurrency is for implementation, not uncontrolled VM execution.

## 3. Dependency DAG

```text
M1.1 registry + result/runner/plan schemas ──> M1.7 Nix app generator ──┐
M1.2 RON/gob codec ──> M1.3 native cc commands ──> M1.4 host runner ──┤
M1.5 launch/mm backend ──> M1.6 image profiles ────────────────────────┤
                      └─> M1.8 doctor/evidence/namespace lifecycle ─────┤
                                                                         v
                                                        M2.1 native cc smoke, both targets ──┐
M1.3 native cc commands ──> M1.9 frozen guest/fixture API ───────────────────────────────────┤
                                                                                             v
                                                                               M2.2 and M2.3 concurrently
                                                                                             |
                                                                               M2.4 integrated 2x GREEN owner gate
                                                                    |
             +----------------------+-----------------------+-------+-------+---------------+
             |                      |                       |               |               |
       M3.1 sharing/leases    M3.2 federation/authority  M3.3 messaging/isolation   M3.4 discovery
       M3.5 cpusrv/domctl     M3.6 roadssrv
             |                      |                       |               |               |
             +----------------------+-----------------------+---------------+---------------+
                                                                    |
                                                       M3.7 core suite registration/evidence
                                                                    |
                       M4.1 migration.proc     M4.2 migration.gpu + inference
                       M4.3 migration.vm + vm  M4.4 GPUI
                       M4.5 fleet              M4.6 telemetry
                                                                    |
                                                       M5 all-app/suite dry-run + live matrix
                                                                    |
                                                       M6 repeat acceptance/docs/pruning
```

M1 tasks are concurrent where their file boundaries allow. M2.1 blocks all live scenario claims. M2.2 and M2.3 prove two different topology shapes before broad conversion. M3 suite agents work concurrently on disjoint experiment directories. M4 agents start only when their production dependencies and venue capabilities are named; a production blocker is recorded, never converted into a pass.

## 4. Task matrix

### M1 — Contracts and infrastructure

| ID | Role / venue | Exclusive area | Dependencies | Deliverable and gate |
|---|---|---|---|---|
| M1.1 | Registry/schema agent, integration | `gates/minimega/{registry.nix,suites.nix,retired.nix,schema/**}`, `gates/minimega/tests/registry/**` | This package | Encode all 67 IDs plus `control.native-cc`; publish versioned result, runner CLI, and rendered-plan schemas; validate unique IDs, nonempty suites, source refs, architectures, capabilities, dependencies, timeouts, and app-name collisions |
| M1.2 | Protocol codec agent, cc | New `r9-cc` RON/gob codec files and golden tests under `r9-cc/tests/` | This package + pinned minimega sources | Derive the versioned native protocol contract directly from commit `3284a63…`; implement safe-Rust RON handshake and Go-gob primitives/messages against upstream-derived vectors; malformed/truncated/version tests |
| M1.3 | Native command agent, cc | `r9-cc` native command/file/response mapping, assigned runner/staging files | M1.2 | Native command IDs, argv exec, background/kill, chunked send/recv, modes, heartbeat, response reporting, reconnect; preserve private QEMU protocols separately |
| M1.4 | Host control agent, integration | `gates/minimega/runner/{cc,commands}/**` | M1.1 runner/result schemas + M1.2 public API; M1.3 for live | Native `vm cc` invocation, response correlation, timeout/cancel, background polling, file/result retrieval, structured verdicts |
| M1.5 | Backend/topology agent, cc | Assigned new minimega backend files and `gates/minimega/{topologies,mm}` | M1.1 rendered-plan schema | LaunchPlan→minimega translation, native backchannel, 13/12/relay topologies, unique disks, namespace lifecycle, final `.mm` rendering; no global clear |
| M1.6 | Image agent, cc | Assigned image/profile/package files | M1.5 plan contract | Reproducible role images for both targets with `dev_vport`, native `r9-cc`, writable `/tmp`, and `services.ccAgent.enable="always"`; no unavailable draft image names |
| M1.7 | Nix agent, integration | `gates/minimega/apps.nix`, assigned `flake.nix` merge point | M1.1 registry + runner/rendered-plan schemas | Generate individual/suite/2x/plan apps and `mm` router/list/doctor against the frozen invocation schema; lazy per-target supply; no giant suite closure |
| M1.8 | Evidence/venue agent, integration | `gates/minimega/runner/{doctor,evidence,lifecycle}/**`, `gates/minimega/tests/{runner,venue}/**` | M1.1 + M1.5 | `mm-doctor`, resource/capability checks, per-attempt evidence layout, timeout/cleanup, summary aggregation, secret/artifact limits |
| M1.9 | Guest/fixture API agent, scenarios | `gates/minimega/{guest,fixtures/common}/**`, `gates/minimega/tests/guest/**` | M1.1 result schema + M1.3 guest execution contract | Publish and freeze the versioned guest experiment/assertion API, result bindings, common persona/policy/image fixture interfaces, examples, and host mock tests required by both vertical slices |

M1.2 and M1.5/M1.6 are independent. M1.4 can develop against recorded native responses before M1.3 is live. M1.7 consumes only M1.1's frozen invocation schema and must not embed every experiment's image in every app closure. M1.9 is the sole producer of the guest/fixture API referenced by M2.2 and M2.3.

### M2 — Blocking vertical slices

| ID | Role / venue | Exclusive area | Dependencies | Deliverable and gate |
|---|---|---|---|---|
| M2.1 | Native protocol integration, cc + integration | `experiments/control/native-cc/**` | M1.1–M1.8 | Actual minimega native `cc` smoke twice on both targets, including binary/large transfer, exec/background/kill/reconnect and response retrieval |
| M2.2 | Permission vertical agent, scenarios | `experiments/permissions/pair-share/**` only | M2.1 + M1.9 frozen guest/fixture API | `perm.pair-share` individually invocable and GREEN twice on both targets with real mesh-backed 9P assertions |
| M2.3 | Discovery vertical agent, scenarios | `experiments/discovery/relay-flood/**` only | M2.1 + M1.9 frozen guest/fixture API | Four-node `disc.relay-flood` individually invocable and GREEN twice on both targets, proving non-permission topology reuse |
| M2.4 | Integration lead | Integrated evidence and owner stop | M2.1–M2.3 | Review native protocol, backend, artifacts, cleanup, failure injection, and repeat evidence; authorize broad scenario conversion |

M2.2 and M2.3 are independent implementation tracks and may proceed concurrently after M2.1 and the M1.9 freeze. Their live minimega attempts remain serialized by venue; neither depends on the other's implementation. No other live experiment is declared runnable before M2.4.

### M3 — Core scenario conversion

Each agent owns only its named experiment directories and uniquely named fixture files. Shared guest/fixture changes return to the API owner as a separate prerequisite.

| ID | Agent | Experiment directories | Dependencies | Deliverable |
|---|---|---|---|---|
| M3.1 | Sharing/lease agent | `permissions/{sharing,leases}/**` | M2.4 | Five sharing and four lease experiments, including real wire replay/splice fault injection and RBAC-equivalent leadership |
| M3.2 | Federation/authority agent | `permissions/{federation,authority}/**` | M2.4 | Five federation and three delegated-authority experiments with explicit registered/unregistered fixtures and revocation evidence |
| M3.3 | Messaging/isolation agent | `permissions/{messaging,isolation}/**` | M2.4 | Seven messaging and two isolation experiments, including direct/dual visibility and actual pager/MMU assertions |
| M3.4 | Discovery agent | Remaining `discovery/**` | M2.3 + M2.4 | Remaining eight discovery experiments with genuine alternate route, dead/reap, roaming, and forged endpoint cases |
| M3.5 | cpusrv/domctl agent | `cpusrv/**`, `domctl-rbac/**` | M2.4 | Three cpusrv and seven RBAC experiments; host-first assertions become real guest/native-cc flows |
| M3.6 | roadssrv agent | `roadssrv/**` | M2.4 | Three compound roadssrv experiments with all internal assertions visible in results |
| M3.7 | Core integration agent, integration | Suite plans and core evidence; registry status updates through the registry/schema agent | M3.1–M3.6 | Every core app/suite dry-run valid; affected live suites run serially twice on supported targets; failures recorded by ID |

M3.1–M3.6 may run concurrently. Their agents do not edit `registry.nix`, `suites.nix`, shared guest APIs, or another suite's fixtures.

### M4 — Advanced and capability-gated scenarios

| ID | Agent | Experiment directories | Dependencies | Deliverable |
|---|---|---|---|---|
| M4.1 | Process migration agent | `migration/proc/**` | M2.4 + named migration production seams | C1/C2/C3/C4/C8 with both negative targets, real paused rollback, rekey, drain, and both PCAP verifications |
| M4.2 | GPU/inference agent | `migration/gpu/**`, `inference/**` | M2.4 + Venus/inference capability | C5/C6 and two-node baseline inference with bit-exact references and measured scaling oracle |
| M4.3 | VM agent | `migration/vm/**`, `vm/**` | M2.4 + nested-r9SL capability | C7 and stationary cluster windows; missing `/dev/vm/clone` fails by name |
| M4.4 | GPUI agent | `gpui/**` | M2.4 + display/input/Venus capabilities | Five GPUI experiments with guest-driven input, frame/clipboard assertions, and separate benchmark output |
| M4.5 | Fleet agent | `fleet/**` | M2.4 + declarative provisioning images | Scenario 1A/2 join and broken-route rollback on declared 13-node and optional 12-node profiles |
| M4.6 | Telemetry agent | `telemetry/**` | M2.4 + owner-enabled fleet venue | Anti-congestion/quiescence, live re-quota, and sustained-load evidence with functional/benchmark separation |

M4 tasks are independent by directory but may share scarce physical venues. Their live execution is serialized by the integration lead; implementation and host tests remain concurrent.

### M5 — Full interface and matrix validation

| ID | Role | Deliverable |
|---|---|---|
| M5.1 | Registry/Nix agents | Every accepted ID has an individual app, 2x app, plan/dry-run output, and explicit suite membership; retired entries generate none |
| M5.2 | Integration + suite owners | All supported functional suites run serially with fresh attempts and aggregated nonzero failure; no empty/skipped GREEN |
| M5.3 | Venue operators | Native aarch64 and x86_64 evidence matrix, named capability failures for unsupported legs, and separate benchmark reports |
| M5.4 | Adversarial review agents | Independent review of native protocol, result authenticity, cleanup, fault injection, and umbrella pass claims |

### M6 — Reconciliation and closeout

1. Replace scattered example orchestration blocks with links to stable experiment IDs.
2. Update `HowItWorks.md`, `UNSAFE-AUDIT.md`, and relevant status documents to match actual behavior.
3. Record exact commits, commands, target/venue, attempts, results, artifacts, and limitations in [VERIFICATION.md](VERIFICATION.md).
4. Run affected host checks and all required live acceptance attempts twice after final integration.
5. Prune completed worker worktrees only when clean and their commits remain reachable from branches.
6. Do not push without explicit owner approval.

## 5. High-conflict file ownership

| File/area | Sole editor |
|---|---|
| `docs/minimega-experiments/**` | Integration lead |
| `gates/minimega/{registry.nix,suites.nix,retired.nix,schema/**}` | Registry/schema agent sole editor; integration reviews and merges without co-editing |
| `gates/minimega/tests/registry/**` | Registry/schema agent |
| `gates/minimega/tests/{runner,venue}/**` | Evidence/venue agent |
| `gates/minimega/tests/guest/**` | Guest/fixture API agent |
| `gates/minimega/apps.nix`, `flake.nix` | Nix agent/integration lead only |
| `gates/minimega/runner/{cc,commands}/**` | Host control agent; no experiment agent edits |
| `gates/minimega/runner/{doctor,evidence,lifecycle}/**` | Evidence/venue agent; no experiment agent edits |
| `gates/minimega/guest/**` | Guest/fixture API agent; frozen before M2.2/M2.3 |
| `gates/minimega/topologies/**`, `mm/**` | Backend/topology agent |
| `gates/minimega/fixtures/common/**` | Guest/fixture API agent |
| `gates/minimega/fixtures/<suite>/**` | Each suite agent only for uniquely assigned files |
| `r9-cc` RON/gob codec files | Protocol codec agent |
| `r9-cc` native command/file/response mapping | Native command agent |
| `r9-cc/src/{lib.rs,main.rs,proto.rs}` | CC worktree lead; integration of landed APIs only |
| `port/src/devvirtioport.rs` and other `port/src` files | CC worktree lead only after owner-approved diff; no experiment agent edits |
| `nix/launch/{plan.nix,image.nix}` shared files | CC worktree lead; new minimega-specific files may belong to backend agent |
| `nix/pkgs/**` and shared package catalogs | Image agent; Nix agent does not co-edit |
| `gates/minimega/experiments/control/**` | CC worktree lead/native protocol integration |
| `gates/minimega/experiments/<suite>/**` | Assigned suite agent only |
| `HowItWorks.md`, `UNSAFE-AUDIT.md`, final evidence | Integration lead |

A shared-file need is resolved by landing a new API first or serializing through the named owner, never by concurrent edits.

## 6. Integration protocol per phase

1. Confirm DAG dependencies, exclusive ownership, clean baselines, and worktree budget.
2. Land RED tests and a small end-to-end tracer before broad implementation.
3. Run focused host tests in the owning worktree and fix defects there.
4. Integrate atomic commits in DAG order into the isolated integration branch.
5. Evaluate every generated app and rendered plan at the integrated commit; worker success alone is insufficient.
6. Run affected live experiments serially from clean namespaces and retain per-attempt evidence.
7. Rerun the complete affected acceptance set twice after final integration.
8. Record exact commits, commands, target, venue, results, measurements, and limitations.
9. Remove a worker only when clean and its commits remain reachable from a branch.

## 7. Artifact and resource budget

- Use small synthetic policies, certificates, packets, models, and UI fixtures. Do not download production model weights for harness tests.
- Keep evidence under `target/minimega/` and prune superseded bulky artifacts after recording concise results.
- Reuse image supply; do not duplicate base images or large assets per agent/worktree.
- Generate unique per-node disks inside the run scratch area and delete only owned run resources.
- Keep Unix/socket and Lima transfer paths short where applicable.
- Do not run global Nix garbage collection, clean unrelated targets, or prune other workstreams.
- Full-cluster execution requires an explicitly sized venue; use minimal node subsets wherever the scenario allows.

## 8. Owner approvals and stop conditions

Stop and report instead of improvising when:

- native RON/gob compatibility cannot be demonstrated against the pinned minimega;
- a `port/src`, syscall, driver, or production wire-format change is needed without approval;
- an experiment requires a production feature that does not exist;
- a required architecture/capability is unavailable and would otherwise be skipped;
- a performance threshold would silently become a universal functional gate;
- a scenario's source assertions remain contradictory after the locked decisions;
- the worktree budget would be exceeded or unrelated workstreams must be disturbed;
- global minimega state would be cleared or another namespace affected;
- a suite would report GREEN with an empty selection, missing app, unexecuted required leg, or ignored failed member;
- a new shared fixture/API is needed outside the assigned ownership; or
- a push is requested without explicit owner approval.
