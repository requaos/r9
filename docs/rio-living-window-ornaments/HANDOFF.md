# Orchestrator Handoff Prompt — Rio Living Window Ornaments

You are the orchestration and integration lead for the Rio Living Window Ornaments implementation. Execute the approved plan with concurrent subagents in an isolated integration worktree. Do not redesign it as a damage renderer, a new vector-backend program, or a separate window manager.

## Repository and isolated venue

Source repository:

```text
/Users/neilskinner/code/r9
```

Use this isolated integration worktree and branch:

```text
/Users/neilskinner/code/r9-wt-rio-ornaments
feat/rio-living-window-ornaments
```

`main` is read-only for this execution. Before creating anything:

1. Run `git worktree list --porcelain` and `git status --short` in the source repository.
2. Respect the global budget of at most three execution worktrees plus `main`, including the isolated integration checkout. Existing unrelated worktrees count; never remove or reuse them without explicit owner confirmation.
3. Create the integration worktree from the owner-approved base ref. Prefer a ref that already contains `docs/rio-living-window-ornaments/`. If the package is still uncommitted in the source checkout, bootstrap by copying only that documentation directory into the isolated worktree, inspect the result, and make one planning-only commit before dispatching workers. Never copy unrelated dirty files or a whole working tree.
4. Make the isolated integration worktree the session's working directory. All subsequent edits, builds, commits, and merges occur there or in the two approved worker worktrees.

Suggested worker venues, created only when dispatched and only within budget:

```text
/Users/neilskinner/code/r9-wt-rio-ornaments-core
feat/rio-ornaments-core

/Users/neilskinner/code/r9-wt-rio-ornaments-rio
feat/rio-ornaments-rio
```

Base workers on the current integration branch. If there is no budget for the isolated integration checkout, wait. If integration fits but one or both workers do not, execute sequentially in the isolated integration worktree; never exceed the budget.

## Read first

1. `docs/rio-living-window-ornaments/rio-living-window-ornaments-plan.md` — authoritative architecture, semantics, phases, and acceptance criteria.
2. `docs/rio-living-window-ornaments/EXECUTION.md` — normative task DAG, agent assignments, exclusive file ownership, integration protocol, and stop conditions.
3. `docs/rio-living-window-ornaments/VERIFICATION.md` — evidence classes, test matrix, commands, and phase ledger.
4. `docs/rio-living-window-ornaments/ornament-reference.md` — original procedural prototype only; subordinate to the authoritative plan.
5. `docs/rio-gpui-full-scene/{README,EXECUTION,VERIFICATION,PRODUCTION-WIRING}.md` — integrated full-scene prerequisites and pending physical gates.
6. `sys/src/libstd_r9/examples/rio/src/{desktop.rs,effects.rs,lib.rs}` and `desktop/{v3d_present.rs,session_view.rs}` — actual retained state, scheduler, CPU renderer, and V3D/Mali scene construction.
7. `sys/src/libstd_r9/examples/rio/tests/{full_frame.rs,frame_phases.rs,p6_sustained_load.rs,desktop_integration.rs}` — existing oracles and test patterns.
8. `sys/src/lib/r9-desktop-config/{CONTRACT.md,src/*,tests/*}`, `sys/src/lib/r9-nixcfg/`, and `nix/modules/r9/desktop-apps.nix` plus `nix/modules/r9-node-options.nix` — configuration layers and frozen-contract rules.
9. `.planning/PROJECT.md` and `UNSAFE-AUDIT.md` — project approval, safety, and verification rules.

## Non-negotiable requirements

- Native production target is `sys/src/libstd_r9/examples/rio`, not `sys/src/cmd/rio`.
- Ornaments are opt-in and disabled by default. Disabled output remains classic rio.
- Use current `Window::rect`/`WindowGeometry::outer()` and configurable border geometry; no fixed four-pixel assumption.
- Only visible settled windows grow art. Reconcile add/remove, geometry, Z order, labels, visibility, workspace, and `DragMode` from current desktop state.
- Movement/resizing/sweep sheds art immediately in the next scheduled complete frame. Removed/hidden/off-workspace windows leave no generator, cache, deadline, or pillar influence.
- All ornament pixels, including tapered-stroke extents, stay outside the owning outer rectangle and inside the screen. Add no input hitboxes and do not change client coordinates.
- Per-window order is optional shadow → ornament → border → body/GUI/terminal, inside existing back-to-front slices. Higher windows occlude lower ornaments naturally.
- Every scheduled frame follows existing Layout → Prepaint → Paint, rebuilds the complete scene/target, and presents once. Idle frames do nothing.
- Damage is only a scheduling/diagnostic hint. Never add partial painting, partial upload, partial `show`, `present_damage`, dirty-tile VOP2 copies, or direct canvas/display flips.
- `Native` remains the only production presentation owner. Ornament code never presents, publishes a GPU resource, or constructs a backend fence/identifier.
- Use one canonical ordered quad representation on CPU, V3D, and Mali. Current `Scene` has no path primitive; do not add `PaintedPath`, backend-specific Bézier shaders, or unequal hardware/software coverage models.
- Use the plan's `+127` rounded straight-alpha rule for CPU ornament composition and the r9-gpui host oracle. Require exact host pixels for opaque and overlapping translucent quads; structural scene equality alone is insufficient. Apply only the narrowly documented physical-hardware rounding exception.
- Include ornament visual revision in shared snapshots and prevent stale V3D/Mali pointer-only base-scene reuse.
- `growthTickMs` controls retained-state sampling, not intrinsic growth speed or vsync. All themes use elapsed `u64` time with bounded catch-up. Fix the prototype's missed-mutation and `last_tick_ms = 0` hazards.
- At static maturity with sway disabled, ornaments contribute no timer deadline and no ornament-only frame. Do not claim zero unrelated process wakeups. Sway with eligible vines is intentionally periodic.
- Enforce the plan's generator-count, per-theme collection, point/tendril/grid/quad/catch-up, per-window-byte, aggregate-grid-byte, and aggregate-memory budgets. Precompute ResourceRequests, use checked arithmetic before every allocation, and use `try_reserve` for Vec-like growth, including moss arrays and pillar columns; fixed-maximum map nodes require count/byte reservation instead. Low-/zero-quad grids still count.
- Apply unified deterministic back-to-front resource admission, not window ID order. Resource-shed windows have no generator/deadline and use fixed coalesced diagnostics; never panic, allocate past a reservation, retain partial output, or retry on a timer forever.
- No new `unsafe`, C dependency, external rasterizer, model file, proprietary artifact, `port/src` change, display-driver change, or private presenter.
- Generic `GpuiCompositor`/`RioScenePresenter`, wsys, and `LegacyPresenter` are not native production substitutes. Do not expand them without a demonstrated production caller and an approved ownership update.
- The `r9-desktop-config` v1 amendment requires explicit owner approval before editing the frozen contract. Preserve old fixture bytes with optional-at-default keys.
- Host mocks, device/packet oracles, QEMU, and physical evidence are separate. Never claim V3D/VOP2/Mali physical success from mocks. Mali remains fail-closed without a real production display backend.
- Use atomic commits with no AI attribution. Do not push without explicit owner approval. Do not clean unrelated files, worktrees, Nix stores, or test assets.

## Execution model

Use the integration worktree plus at most two workers. Many subagents may run concurrently inside those venues only with disjoint file ownership. No two agents edit the same file. Each worktree has one commit serializer; concurrent agents do not race `git add`/`git commit`.

| Venue | Primary ownership |
|---|---|
| Isolated integration worktree | Plan/evidence/docs, `r9-desktop-config`, `r9-nixcfg`, Nix projection/options/fixtures, parity catalogs and `tools/nixcfg-parity`, O5.1 `flake.nix` app registration, `rio/src/lib.rs`, merges, owner stops, final checks |
| Core worker | `rio/src/ornament/**` and separate core/theme test files |
| rio worker | `desktop.rs`, `effects.rs`, `desktop/v3d_present.rs`, `desktop/session_view.rs`, approved `gpui_compositor.rs`, and native integration tests |

Four theme agents may work concurrently on `moss.rs`, `pillars.rs`, `serifs.rs`, and `filigree.rs` with separate test files. The core lead alone edits `mod.rs`, `manager.rs`, `math.rs`, and `raster.rs`. The rio lifecycle lead alone edits `desktop.rs`; CPU and GPU agents own their separate adapter files. Consult `EXECUTION.md` before every dispatch.

## Dependency order

```text
O0 baseline, API contracts, RED oracles, config-amendment approval
  -> O1 additive configuration + retained lifecycle/math/raster core
  -> O2 four themes in parallel + CPU/GPU adapter oracles
  -> O3 production reconciliation, scheduler, reload, CPU full-scene integration
  -> O4 V3D/Mali complete-scene parity and production caller audit
  -> O5 symmetric QEMU, stress, performance, docs, repeat checks
  -> O6 authorized physical acceptance + explicit V3D scope decision or pending/fail-closed status
```

Configuration type signatures must be fixed before core code depends on them. O2 waits for a compiling core contract. O3 waits for all themes and configuration. O4 waits for CPU full-frame oracle parity. O6 is never replaced by host/QEMU evidence.

## Phase instructions

### O0 — Baseline and contracts

- Record baseline HEAD, existing worktrees, current tests, and the actual V3D → Mali → CPU production map.
- Obtain the frozen-config amendment approval.
- Add RED tests for disabled defaults, dwell/maturity, all lifecycle transitions, revisions, exterior stroke clipping, no-op timers, full-frame equivalence, and invalid config.
- Preserve the reference prototype but follow the new plan where they differ.

### O1 — Configuration and core

- Implement all Nix, normalized projection, r9-nixcfg, runtime settings, validation, v1 codec, and fixture layers.
- Implement manager reconciliation, visual revision, deadlines, deterministic math, common clipped raster quads, and resource bounds.
- Prove existing configuration bytes remain unchanged and the feature remains disabled.

### O2 — Themes and adapters

- Implement the four reference-inspired generators with elapsed-time semantics and complete mutation reporting.
- Implement CPU source-over quads and V3D/Mali ordered `ScenePrimitive::Quad` adapters.
- Use recording/full-scene oracles; do not paint or present from generators.

### O3 — Native lifecycle and CPU production

- Store the manager in `WindowedDesktop`, configure it from `DesktopStyle.resolved`, and reconcile before snapshots/presentation.
- Add revision to `SceneSnapshot`, deadline multiplexing, revision-driven scheduler requests, live activation, label invalidation, resize/seat/fallback handling.
- Insert ornaments in every CPU scene slice after shadow and before border/body.
- Match a fresh full-frame oracle after every transition and preserve idle/phase/full-upload/one-show contracts.

### O4 — V3D/Mali production parity

- Insert the same quads in `V3dDesktop::prepaint` with screen clips and stable order.
- Invalidate pointer-only base reuse on ornament revision and preserve GUI atlas/readback and fallback behavior.
- Audit actual callers; do not modify generic test-only GPUI/wsys paths unless the plan's stop condition is resolved explicitly.

### O5 — Gates and hardening

- Add symmetric x86_64/aarch64 QEMU four-window lifecycle/framebuffer coverage and full-gate wiring.
- Stress overlapping windows, all themes, GUI/text, resize/sweep, config churn, atlas eviction, reset/fallback/recovery, oversized grids, more than 32 eligible windows, and low-/zero-quad generators exhausting aggregate memory/grid budgets. Assert `resource_stats` never exceeds a cap.
- Record tick/raster/frame p50/p95/p99, primitive counts, retained memory, scheduler depth, and idle behavior.
- Run final affected checks twice, update documentation/evidence, and safely remove completed worker worktrees.

### O6 — Physical gates

- Run Orange Pi 5 Pro/RK3588S CPU/VOP2 scenarios with captures/logs/timings. Test Mali there only through a real production display backend; otherwise record explicit fail-closed evidence. RK3588S has no VideoCore/V3D path.
- Keep V3D physical validation scope-pending: `.planning/PROJECT.md` marks Raspberry Pi hardware out of scope. Do not run Raspberry Pi 4B/BCM2711 without explicit owner approval, never record Orange Pi as V3D evidence, and otherwise report V3D physical evidence as out-of-scope/unclaimed.
- Validate full-frame correctness, ordering/clipping, physical pixel rules, no stale art/tearing/double presentation, and release/vsync under sustained input on each authorized backend.
- If hardware is unavailable, finish with “host/QEMU complete; physical gates pending,” not a false completion claim.

## Verification protocol

For each phase:

1. Confirm dependencies and exclusive ownership. Commit RED tests and a small vertical tracer before broad implementation.
2. Run affected worker tests, integrate atomically in dependency order, then rerun integration tests at the integrated commit.
3. Run only affected checks during work; run the complete affected set twice after final integration. Use the command list in `VERIFICATION.md`.
4. Include real `nix eval` parity using `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` and `cargo run --manifest-path tools/nixcfg-parity/Cargo.toml` from the repository root. Register every fixture in both catalogs and add the enabled artifact mapping; do not use the nonexistent `cargo xtask nixcfg-parity` command.
5. Record exact commit IDs, commands, results, evidence class, memory/performance, and limitations in `VERIFICATION.md`.
6. Update `HowItWorks.md` and configuration documentation when behavior lands. Document any new unsafe site in `UNSAFE-AUDIT.md`; the intended count is zero.
7. Keep raw logs under `target/gates/rio-living-window-ornaments/` and prune superseded logs. Reuse existing fixtures and assets.
8. Before worktree removal, require a clean status and confirm commits remain reachable from a branch. Do not delete branches or unrelated workstreams.
9. Stop for owner approval before any frozen-contract change not already approved, `port/src`/driver work, worktree-budget exception, architecture expansion, Raspberry Pi/out-of-scope hardware work, or push.

## Completion evidence

Do not declare host implementation complete until all are demonstrated:

- Default-disabled additive configuration passes all layers and old fixtures remain byte-identical.
- All lifecycle paths reconcile correctly, including native wctl, labels, hide/workspace, close, pillar supporters, reload, and cancellation.
- All four themes are deterministic, elapsed-time based, bounded, strictly exterior, and mature correctly.
- `resource_stats` stays within generator-count, per-theme, per-window, aggregate-grid, aggregate-memory, and quad caps under low-/zero-quad and over-32-window pressure; overflow has deterministic admission, fixed diagnostics, and no timer retry.
- CPU output matches a from-scratch oracle after every transition; idle frames emit no operations.
- V3D/Mali complete scenes preserve order/clips, exactly match canonical CPU host-oracle pixels, and invalidate stale base caches; exactly one Paint render occurs.
- No ornament hitbox, partial render/upload/scanout, private presenter, or new path backend exists.
- Mature static ornaments contribute no deadline; changed ticks coalesce through the bounded scheduler.
- Sustained-load memory/performance and symmetric QEMU evidence are recorded; affected checks pass twice.
- Documentation and evidence distinguish host, device/packet, QEMU, and physical results; worker worktrees are pruned.

Return a final report containing:

- O0–O6 and task status with commit IDs.
- Files changed, ownership/integration conflicts, and owner approvals.
- Exact tests run and repeat results.
- H/D/Q/P evidence, frame/tick timings, memory, primitive counts, and idle/queue behavior.
- Worktrees pruned and artifact/log status.
- Remaining physical, fail-closed, or explicitly out-of-scope work.

## Start now

Inspect the source tree and worktree budget, establish the isolated integration worktree using the approved base and bootstrap rule above, read the plan and ownership matrix, and record the O0 baseline. Dispatch only non-overlapping O0 work first. Obtain the config-amendment approval before O1 contract edits, then execute the DAG with concurrent theme/adapter agents and integrated full-frame oracles. Keep all changes out of `main`, keep full-scene correctness ahead of visual optimization, and do not push without explicit owner approval.
