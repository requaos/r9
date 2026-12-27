# Rio Living Window Ornaments — Concurrent Execution Matrix

**Status:** proposed; no implementation phase has started
**Integration venue:** an isolated `feat/rio-living-window-ornaments` worktree, never `main` directly
**Authoritative design:** [rio-living-window-ornaments-plan.md](rio-living-window-ornaments-plan.md)

## 1. Execution and worktree budget

Use one isolated integration worktree and at most two worker worktrees. Together with `main`, this respects the global limit of three execution worktrees plus `main` and leaves unrelated workstreams alone.

| Venue | Suggested directory / branch | Ownership |
|---|---|---|
| Integration + configuration | `/Users/neilskinner/code/r9-wt-rio-ornaments` / `feat/rio-living-window-ornaments` | This documentation package, `r9-desktop-config`, `r9-nixcfg`, Nix options/projection/fixtures, merges, evidence, final checks |
| Core + themes | `/Users/neilskinner/code/r9-wt-rio-ornaments-core` / `feat/rio-ornaments-core` | `rio/src/ornament/**`, `rio/tests/ornament_{manager,raster,moss,pillars,serifs,filigree}.rs` |
| rio integration | `/Users/neilskinner/code/r9-wt-rio-ornaments-rio` / `feat/rio-ornaments-rio` | `rio/src/{desktop.rs,effects.rs,gpui_compositor.rs}`, `rio/src/desktop/{session_view.rs,v3d_present.rs}`, production rio integration tests |

Before creating any checkout, run `git worktree list --porcelain`. Existing unrelated worktrees count toward the budget. Do not remove, reuse, or prune them without their owner's explicit confirmation. If there is no budget for the isolated integration checkout, wait. If integration fits but one or both workers do not, execute sequentially in the isolated integration worktree.

The integration branch must contain this plan package before workers are based on it. Workers branch from the integration branch, not from an older `main`. Integrate worker commits only into the isolated integration branch.

## 2. Concurrency rules

1. No two agents edit the same file, even in different tasks.
2. A worktree has one commit serializer. Concurrent agents may edit disjoint files, but only that worktree's lead stages and commits, one atomic commit at a time.
3. Shared API changes land on the integration branch before dependent workers rebase or restart from that commit.
4. Do not create per-theme, per-test, or per-review worktrees. Four theme agents can work concurrently in the core worktree on separate modules and test files.
5. Keep each commit buildable after its phase's RED-test exception has been resolved. Record intentionally failing RED commits and do not merge them as green work.
6. Integrate in dependency order. Resolve conflicts in the integration checkout; do not ask two workers to edit each other's ownership area.
7. Do not push without explicit owner approval. Do not add AI attribution to commit messages.

## 3. Dependency DAG

```text
O0 baseline, contracts, RED scenarios, owner approval for config amendment
  |
  +--> O1 additive desktop/Nix configuration ------------------+
  |                                                           |
  +--> O1 core lifecycle/math/raster API <---------------------+
             |                           |
             |                           +--> O2 CPU/GPU adapter scaffolding and oracles
             +--> O2 four themes in parallel                  |
                            \_________________ ______________/
                                              v
                              O3 production lifecycle, scheduler, CPU, reload
                                              |
                                              v
                              O4 V3D/Mali and applicable GPUI parity
                                              |
                                              v
                              O5 QEMU, stress, performance, docs, repeat checks
                                              |
                                              v
                              O6 authorized physical acceptance + explicit V3D scope decision (venue/scope gate)
```

O1 configuration and core work may overlap only after the shared configuration type signatures are fixed. Otherwise configuration lands first. O2 theme agents work in parallel after the core generator/raster contract compiles. O3 waits for all four themes and the configuration amendment. O4 waits for CPU oracle parity. O5 waits for every production code path. O6 is not replaceable by host mocks or QEMU.

## 4. Task matrix

| ID | Venue / agent | Owned area | Dependencies | Deliverable and gate |
|---|---|---|---|---|
| O0.1 | Integration lead | Docs/evidence only | None | Record baseline commit, existing worktrees, current full-scene status, test baseline, and production presenter map |
| O0.2 | Core lead | `ornament/mod.rs`, contract tests | O0.1 | Pin public lifecycle, revision, emission, deadline, bounds, and overflow contracts; add RED manager/raster scenarios |
| O0.3 | Configuration lead | Planning docs/proposed fixtures only; not the frozen contract | O0.1 | Draft additive v1 amendment; obtain explicit owner approval before changing `r9-desktop-config/CONTRACT.md` or code |
| O0.4 | rio lead | `tests/full_frame.rs`, `tests/frame_phases.rs`, new ornament integration tests | O0.1 | Add disabled-default, Z-order, exterior-clip, idle, revision, and full-frame oracle RED scenarios |
| O1.1 | Configuration agent | `sys/src/lib/r9-desktop-config/**` | Approved O0.3 | Typed settings, defaults, validation, resolution, optional v1 wire keys, old-fixture byte stability, round trips |
| O1.2 | Nix agent | `nix/modules/r9/desktop-apps.nix`, `nix/modules/r9-node-options.nix` | O1.1 types fixed | Nix options, range/enum assertions, node projection, disabled defaults |
| O1.3 | nixcfg parity agent | `sys/src/lib/r9-nixcfg/**`, `gates/nixcfg/fixtures/**`, `gates/nixcfg/parity-fixtures.nix`, `tools/nixcfg-parity/**` | O1.1 | Typed projection, JSON/emitter/catalog support, registered valid/invalid fixtures, real Nix parity, option audit, and `ornaments.enable` → `desktop.cfg` artifact mapping with an enabled positive fixture |
| O1.4 | Core lead | `ornament/{manager,math,raster,mod}.rs` | Config types fixed | Reconciliation, dwell/maturity, deadlines, revision, deterministic seed/math, pre-allocation ResourceRequest/accounting, fixed diagnostics, unified Z-order resource admission, bounded raster quads |
| O2.1 | Moss agent | `ornament/moss.rs`, `tests/ornament_moss.rs` | O1.4 | Moss/fungi/vines stages, checked border-array/mushroom/vine budgets, sway policy, exterior safety, deterministic maturity |
| O2.2 | Pillars agent | `ornament/pillars.rs`, `tests/ornament_pillars.rs` | O1.4 | Capitals/shafts/bases, checked width-derived column cap, fade modes, span placement, moving-window ledge reconciliation |
| O2.3 | Serifs agent | `ornament/serifs.rs`, `tests/ornament_serifs.rs` | O1.4 | Construction guides, arcs, capped plates/paths, tapered cubic strokes through common rasterizer |
| O2.4 | Filigree agent | `ornament/filigree.rs`, `tests/ornament_filigree.rs` | O1.4 | Clothoid stems, counter-curls, occupancy avoidance, checked grid/point allocation ceilings, bounded growth |
| O2.5 | CPU adapter agent | `effects.rs`, `tests/ornament_cpu.rs` | O1.4 API | Ordered quads with canonical rounded source-over oracle semantics; no new partial paint/upload/show path |
| O2.6 | GPU adapter agent | `desktop/v3d_present.rs`, `tests/ornament_gpu.rs` | O1.4 API | Complete `Scene` quad emission after shadow and before border/body, screen clips, exact host-oracle pixels, no path primitive |
| O3.1 | rio lifecycle lead | `desktop.rs` | O1 and O2 integrated | Manager ownership, current-window reconciliation, snapshot revision, all geometry/label/visibility sources; integration lead registers `lib.rs` |
| O3.2 | Scheduler agent | `desktop.rs` through rio lead; separate test file | O3.1 API | Earliest-deadline multiplexing, late-tick handling, no-op timeout, zero ornament-owned mature wakeups, bounded scheduler request |
| O3.3 | Reload agent | `session_view.rs`, `tests/ornament_reload.rs`; `desktop.rs` edits through rio lifecycle lead | O1 config + O3.1 | Initial configuration, neutral-pointer live activation, disable/theme changes, resize/seat/fallback invalidation |
| O3.4 | rio lead | CPU presenter and full-frame tests | O3.1–O3.3 | Production CPU output matches a fresh oracle after every lifecycle/theme transition; exactly one full-frame show |
| O4.1 | GPU integration agent | `desktop/v3d_present.rs` | O3.4 | V3D/Mali complete-scene parity, base-scene/pointer-only invalidation, no atlas or presentation regression |
| O4.2 | GPUI adapter agent | `gpui_compositor.rs`, `tests/ornament_gpui.rs` | O3.4 | Only if a production caller requires it: explicit ornament snapshot adapter through existing Layout/Prepaint/Paint; legacy wrappers default disabled |
| O4.3 | Integration lead | All production callers | O4.1 plus O4.2 when required | Prove V3D → Mali → software selection and fallback still render complete current ornaments once, with no private presenter |
| O5.1 | Test agent | Ornament-specific QEMU files under `gates/`, `xtask` full-gate wiring, `flake.nix` app registration | O4 | Symmetric x86_64/aarch64 QEMU lifecycle/framebuffer scenario wired into the full gate, with every referenced flake app defined |
| O5.2 | Stress agent | `rio/tests/ornament_sustained_load.rs` and other uniquely named ornament stress tests | O4 | Occlusion, sweep, resize, removal, config churn, fallback/recovery, oversized grids, low/zero-quad generators exceeding aggregate memory/grid/window budgets, simultaneous global overflow, bounded diagnostics, memory and p50/p95/p99 measurements |
| O5.3 | Integration lead, optionally using a read-only documentation reviewer | `HowItWorks.md`, config docs, `VERIFICATION.md` | O5.1/O5.2 evidence | Actual behavior, defaults, limitations, evidence classes, commits and commands; no unsupported hardware claims |
| O6.1 | Hardware operator + integration lead | Physical venue evidence | O5 | Orange Pi 5 Pro CPU/VOP2 and real-backend/fail-closed Mali gates; V3D remains scope-pending because Raspberry Pi is out of project scope, with no Pi run without explicit owner approval |

O1.2 is limited to the existing desktop option/validation and node-projection files; it is not permission to reorganize unrelated Nix modules.

## 5. Shared-file integration ownership

| File/area | Sole editor |
|---|---|
| `docs/rio-living-window-ornaments/*` | Integration lead |
| `rio/src/ornament/mod.rs`, `manager.rs`, `math.rs`, `raster.rs` | Core lead |
| One theme module and its matching test | Its named theme agent |
| `rio/src/desktop.rs` | rio lifecycle lead |
| `rio/src/lib.rs` | Integration lead |
| `rio/src/effects.rs` | CPU adapter agent |
| `rio/src/desktop/v3d_present.rs` | GPU adapter agent |
| `rio/src/gpui_compositor.rs` | GPUI adapter agent, only when required |
| `rio/src/desktop/session_view.rs` | Reload agent |
| `sys/src/lib/r9-desktop-config/**` | Configuration agent |
| `sys/src/lib/r9-nixcfg/**` | nixcfg parity agent |
| `gates/nixcfg/fixtures/**`, `gates/nixcfg/parity-fixtures.nix`, `tools/nixcfg-parity/**` | nixcfg parity agent |
| Nix desktop options/node projection | Nix agent |
| `flake.nix`, ornament QEMU gates, xtask full-gate wiring | O5.1 test agent |
| `HowItWorks.md`, `UNSAFE-AUDIT.md`, final evidence | Integration lead |

If a required change falls outside these areas, stop and have the integration lead amend the ownership matrix before editing. No `port/src` or display-driver change is expected; any such need is an owner stop, not incidental ornament work.

## 6. Integration protocol per phase

1. Confirm dependencies and ownership; snapshot `git status --short` and current HEAD.
2. Land RED tests and a minimal vertical tracer before broad implementation.
3. Run only affected tests in worker worktrees. Fix defects in the owning workstream.
4. Produce atomic commits with tests and implementation for each coherent task. No AI attribution.
5. Integrate into the isolated integration branch in task/dependency order.
6. Run the phase's integration oracle and standard affected checks. Record commit IDs and exact results in `VERIFICATION.md`.
7. Re-run affected checks after the final integration commit. Do not infer success from an earlier worker run.
8. Remove a completed worker worktree only when clean and its commits are reachable from its branch. Keep the branch until the owner accepts the work.

## 7. Artifact and log budget

- Use small synthetic desktop/window fixtures; no model files or proprietary artifacts are relevant to this program.
- Keep raw logs under `target/gates/rio-living-window-ornaments/` in the integration worktree and prune superseded logs after recording concise results.
- Reuse existing test fonts and desktop fixtures. Do not duplicate large images, fonts, kernels, or QEMU disks for each agent.
- Do not run global Nix garbage collection and do not clean unrelated `target/` directories.
- Remove each completed worker checkout promptly; never accumulate per-phase worktrees.

## 8. Stop conditions

Stop and report instead of improvising when:

- the frozen desktop-config amendment lacks explicit owner approval;
- the three-execution-worktree budget would be exceeded or an unrelated checkout must be disturbed;
- a correct implementation requires damage-based painting, partial upload, partial scanout, a second presenter, new input hitboxes, or client coordinate changes;
- a new `r9-gpui` path primitive or backend-specific shader appears necessary rather than the agreed common quad representation;
- a production display, `port/src`, or driver change appears necessary;
- host mocks are the only evidence for a requested physical-hardware claim;
- V3D physical work would require Raspberry Pi hardware, which `.planning/PROJECT.md` marks out of scope; keep it scope-pending unless the owner explicitly approves a venue expansion;
- tests reveal a pre-existing full-scene defect outside the owned files. Isolate it with a regression test and route it back to the full-scene program rather than hiding it in ornament code.
