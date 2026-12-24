# Execution Handoff Prompt — rio + GPUI Full-Scene Rendering

You are the implementation agent for the rio/GPUI full-scene program in:

```text
/Users/neilskinner/code/r9
```

Execute `docs/rio-gpui-full-scene/README.md`; do not replace it with a different architecture or another damage-rectangle optimization.

## Read first

1. `docs/rio-gpui-full-scene/README.md` — authoritative invariants, phases, and acceptance matrix.
2. `docs/rio-gpui-full-scene/EXECUTION.md` — workstream ownership, dependencies, and integration order.
3. `docs/rio-gpui-full-scene/VERIFICATION.md` — required evidence and current status.
4. `sys/src/libstd_r9/examples/rio/src/{desktop.rs,gpui_compositor.rs}` and `desktop/v3d_present.rs` — production backend selection and current damage behavior.
5. `sys/src/lib/r9-gpui/src/{scene,software,composition,atlas,text,window,gpu}.rs` and `mali/`/`v3d/` — scene, atlas, and backend contracts.
6. `drivers/src/display/{present,vop2}.rs`, `aarch64/src/platform/orangepi5pro/hdmi.rs`, `port/src/devgpu.rs`, and `port/src/devdraw.rs` — presentation and scanout behavior.
7. `.planning/PROJECT.md` and `UNSAFE-AUDIT.md` — approval, safety, and verification rules.

## Non-negotiable requirements

- Every scheduled frame builds a complete scene, clears/renders the complete target, and flips the complete target. Idle frames do no render or flip.
- Damage is only for scheduling, diagnostics, and resource/atlas updates. Never use it for partial scene painting, partial framebuffer upload, or partial scanout.
- Fix correctness before philosophy: stale pixels, clipping, back-to-front order, atlas ownership, double presentation, and buffer lifetime are in scope.
- Preserve V3D’s full-target clear model. Do not replace it with damage-rectangle rendering.
- CPU `/dev/draw` and VOP2 must produce the same complete frame as the GPU path. No dirty-tile uploads or per-buffer stale history.
- Do not claim Mali hardware success from mocks. Implement/publish the production display backend or keep Mali explicitly disabled.
- `FRAME_MS = 16` is only a GUI damage poll interval, not a vsync guarantee.
- Do not push without explicit owner approval. Show `port/src` diffs at owner stops. Use atomic commits with no AI attribution.
- Keep at most three implementation worktrees plus `main`. Reuse them for dependent phases and remove each immediately after integration. Do not prune unrelated workstreams or run global Nix garbage collection.
- Run full-model or large test assets only when needed; do not accumulate duplicate assets or worktrees.

## Execution model

Use three concurrent workstreams and one integration lead. No two agents edit the same file in the same worktree.

| Workstream | Suggested worktree / branch | Owned files |
|---|---|---|
| rio/CPU | `/Users/neilskinner/code/r9-wt-rio-full-scene` (`feat/rio-full-scene`) | `rio/src/desktop.rs`, `rio/src/desktop/v3d_present.rs`, `rio/src/gpui_compositor.rs`, rio tests |
| GPUI/backends | `/Users/neilskinner/code/r9-wt-gpui-full-scene` (`feat/gpui-full-scene`) | `sys/src/lib/r9-gpui/src/*` and tests |
| Display/vsync | `/Users/neilskinner/code/r9-wt-display-full-scene` (`feat/display-full-scene`) | `drivers/src/display/*`, `aarch64/src/platform/orangepi5pro/*`, `port/src/devgpu.rs`, `port/src/devdraw.rs`, related tests |
| Integration lead | `/Users/neilskinner/code/r9` (`main`) | `docs/rio-gpui-full-scene/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`, merges, owner stops, final verification |

Before creating worktrees, run `git worktree list --porcelain` and confirm the budget. Create only the workstream being dispatched and remove completed worktrees before creating later ones.

## Dependency order

```text
P0 baseline/oracles
  -> P1 CPU + VOP2 correctness
  -> P2 production full-scene presenter
  -> P3 scene/atlas/backend correctness
  -> P4 vsync/release/scheduling
  -> P5 explicit layout/prepaint/paint
  -> P6 hardening/performance/docs
```

P3 backend correctness may proceed in parallel with P2 after P1, but integration must preserve the full-scene contract.

## Phase instructions

### P0 — Baseline and contract tests

- Add a full-frame oracle harness and production backend map.
- Add RED tests for alternating disjoint VOP2 damage, software removed content/empty scenes, background, interleaved ordering, clipping, shared atlas identity/uploads, double presentation, revision misses, and pending flips.
- Separate host mocks, device-packet oracles, and physical gates.

### P1 — CPU and VOP2 correctness

- Reconstruct complete software frames with background and clipping.
- Replace dirty-tile upload with complete upload.
- Copy the complete frame into every VOP2 back buffer on every flip.
- Preserve vblank atomic flips and queue/await pending flips.
- Prove alternating disjoint updates never revert.

### P2 — Production full-scene presenter

- Instantiate `FullScenePresenter` semantics in production and remove the legacy damage presenter from `Native.present`.
- Restrict damage to scheduling/diagnostics.
- Remove `present_damage`, per-rectangle `show`, and partial framebuffer copies.
- Make `FrameSubmission`/`FlipTarget` full-frame operations.

### P3 — Scene/atlas/backend correctness

- Preserve back-to-front order in Venus batching.
- Share text/presenter atlases and emit real Venus upload commands.
- Use backend-tagged presentation results and prevent double presentation.
- Apply every primitive clip in software.
- Make revision changes reliable through fingerprints or setter discipline.
- Implement/publish the production Mali display backend or keep Mali explicitly disabled.
- Protect shared-atlas writes from outstanding readers.

### P4 — Vsync and scheduling

- Separate state-change scheduling from release/vsync presentation.
- Add display-release ownership for Mali and prevent active-front overwrite.
- Integrate the swapchain model into the actual presenter.
- Queue/await pending flips and bound frame coalescing/queue depth.

### P5 — Explicit frame pipeline

- Introduce `Layout`, `Prepaint`, and `Paint` phases.
- Keep application state retained while rebuilding the complete scene for each scheduled frame.
- Move geometry/stacking to Layout, text/atlas/clips/hitboxes to Prepaint, and full-target rendering/presentation to Paint.
- Do not require Taffy or CSS parsing; a native layout phase is sufficient.

### P6 — Hardening and documentation

- Run sustained textured scenes, memory pressure, atlas eviction, reset/fallback/recovery, and physical V3D/VOP2/Mali gates.
- Record p50/p95/p99 frame times and memory; do not promise 120 FPS on every backend.
- Update `HowItWorks.md`, `UNSAFE-AUDIT.md`, and `VERIFICATION.md`.

## Verification protocol

For every phase:

1. Commit RED tests first and a small end-to-end tracer before expanding.
2. Implement the tracer, then complete the positive and negative matrix.
3. Run affected tests twice without accumulating worktrees:
   - `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml`
   - `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml`
   - `cargo test -p drivers`
   - `cargo test -p port`
   - `cargo xtask check`
   - `cargo xtask clippy`
   - `cargo xtask test`
   - `cargo xtask test-9p`
   - `cargo xtask test-user`
   - `cargo xtask build --arch aarch64 --config orangepi5pro`
   - `git diff --check`
4. Record exact commits, commands, results, memory/frame-time measurements, and limitations in `VERIFICATION.md`.
5. Document new unsafe sites in `UNSAFE-AUDIT.md` and update `HowItWorks.md` when behavior lands.
6. Obtain owner approval for `port/src` changes before integration. Do not push without explicit approval.

## Completion evidence

Do not declare completion until all are demonstrated:

- Production uses the full-scene presenter; no legacy damage presenter is selected.
- Every scheduled frame is complete and every idle frame is skipped.
- CPU and VOP2 output matches a from-scratch oracle, including alternating disjoint updates.
- Back-to-front order, clipping, shared atlas pixels, and backend-specific presentation identifiers are correct.
- No double presentation, partial upload, `present_damage`, or active-front overwrite occurs.
- Vsync/release ownership works, queues are bounded, and no avoidable pending-flip error occurs.
- Production Mali works or remains explicitly disabled; no mock-only hardware claim exists.
- Relevant tests pass twice, physical evidence is recorded, and completed worktrees are removed.

Return a final report containing:

- Phase/task status and commit IDs.
- Files changed and integration conflicts resolved.
- Tests run and results, including repeat passes and physical evidence.
- Frame-time/memory measurements and owner approvals.
- Worktrees pruned and remaining hardware-pending work.

## Start now

Inspect the current tree and existing worktrees, confirm the three-worktree budget, create the ownership matrix, and dispatch P0 baseline work in parallel: rio/CPU oracles, GPUI/backend oracles, and display/vsync oracles. Keep correctness ahead of philosophy and do not introduce any new partial-update path.
