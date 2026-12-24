# rio + GPUI full-scene execution matrix

Execution lead: main integration worktree `/Users/neilskinner/code/r9` (`main`).
No two worktrees edit the same file; the integration lead lands each workstream's
commits in dependency order and removes its checkout immediately afterward.

## Worktree and file-ownership matrix

| Workstream | Phase | Worktree / branch | Owned files | Status |
|---|---|---|---|---|
| Main integration | all | `/Users/neilskinner/code/r9` (`main`) | `docs/rio-gpui-full-scene/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md`, merges, owner stops, final verification | active planning |
| rio/CPU | P0/P1/P2/P5 | `r9-wt-rio-full-scene` (`feat/rio-full-scene`) | `sys/src/libstd_r9/examples/rio/src/desktop.rs`, `desktop/v3d_present.rs`, `gpui_compositor.rs`, and rio tests | P0-P6 integrated; worktree removed |
| GPUI/backends | P0/P3/P5 | `r9-wt-gpui-full-scene` (`feat/gpui-full-scene`) | `sys/src/lib/r9-gpui/src/*` and tests | P0-P6 integrated; worktree removed |
| Display/vsync | P0/P1/P4 | `r9-wt-display-full-scene` (`feat/display-full-scene`) | `drivers/src/display/*`, `aarch64/src/platform/orangepi5pro/*`, `port/src/devgpu.rs`, `port/src/devdraw.rs`, related tests | P0-P4 integrated; worktree removed |

Create workstreams only when dispatched. Reuse them for dependent phases and
remove each immediately after integration. Do not create per-task or per-test worktrees.

## Dependency DAG

```text
P0 baseline/oracles
  |
  v
P1 CPU + VOP2 correctness
  |
  v
P2 production full-scene presenter
  |
  v
P3 scene/atlas/backend correctness
  |
  v
P4 vsync/release/scheduling
  |
  v
P5 explicit layout/prepaint/paint
  |
  v
P6 hardening/performance/docs
```

P3 may proceed in parallel with P2 after P1, but integration must preserve the
full-scene contract. P5 waits for P4 so the new frame API does not hide buffer
or scheduling defects.

## Shared-file integration owners

| File or area | Owner |
|---|---|
| `docs/rio-gpui-full-scene/*` | Integration lead |
| `HowItWorks.md`, `UNSAFE-AUDIT.md` | Integration lead |
| `rio/src/desktop.rs`, `desktop/v3d_present.rs`, `gpui_compositor.rs` | rio/CPU workstream |
| `sys/src/lib/r9-gpui/src/*` | GPUI/backends workstream |
| `drivers/src/display/*` | Display/vsync workstream |
| `aarch64/src/platform/orangepi5pro/*` | Display/vsync workstream |
| `port/src/devgpu.rs`, `port/src/devdraw.rs` | Display/vsync workstream; owner approval required before integration |

## Workstream contracts

### rio/CPU

- P0: production wiring map and full-frame oracle scenarios.
- P1: complete software frame reconstruction and full upload.
- P2: production `FullScenePresenter`, legacy presenter removal, and damage-only scheduling.
- P5: explicit layout/prepaint/paint frame API with retained application state.

### GPUI/backends

- P0: ordering, clipping, atlas, revision, and double-presentation RED tests.
- P3: stable back-to-front batching, shared atlas ownership, real Venus uploads,
  backend-tagged presentation, software clipping, revision reliability, and atlas lifetime.
- P5: prepaint text/atlas/clip/hitbox implementation and complete scene emission.

### Display/vsync

- P0: alternating disjoint VOP2 damage and pending-flip RED tests.
- P1: complete VOP2 back-buffer copy on every flip and pending-flip handling.
- P4: display-release ownership, active-front protection, bounded queues, and
  actual vsync integration.
- Production Mali display backend implementation/publication, or an explicit
  fail-closed disabled state with no mock-only success claim.

## Disk and worktree budget

- Maximum: three active implementation worktrees plus `main`.
- Reuse workstreams for dependent phases and remove each immediately after integration.
- Before removal, require `git status --porcelain` to be empty and confirm all commits
  remain reachable from a branch. Removal deletes ignored build artifacts as intended.
- Do not accumulate duplicate test assets or model files. Use small synthetic fixtures
  for host tests and only necessary physical assets for hardware tests.
- Keep raw logs under `target/gates/rio-gpui-full-scene/` and prune superseded logs
  with each phase. Concise results belong in `VERIFICATION.md`.
- Do not run global Nix garbage collection or prune unrelated workstreams.

## Owner approval log

| Date | Stop | Decision |
|---|---|---|
| 2026-12-24 | Full-scene direction and correctness-first ordering | Approved by owner |
| 2026-12-24 | Three-worktree execution and artifact budget | Approved by owner |

## Current integration status

- P0 baseline integrated at `facfc9b3` (rio `c5e6bb5e`, display `6bd04f86`,
  GPUI `d753487f`; production wiring map `91c8dd02`). P0 added test harnesses
  and RED contracts only; no production behavior changed.
- P1 integrated at `d06aa23b` (GPUI `7d486134`, display `cf506b27`):
  software clears/clips/orders complete frames and `SharedDisplay` uploads
  complete frames; VOP2 copies complete frames and coalesces pending flips;
  aarch64 HDMI glue builds with the VOP2/HDMI features.
- P2 integrated at `2b065535`: rio `FullScenePresenter` (`7f0d974b`), GPUI
  Mali damage path removal (`02864251`), display full-frame present queue and
  simplefb (`ff5b6f2e`, `b2789561`).
- P3 integrated at `f103e8f9` (GPUI `bae1bbba`, rio adaptation `1859c2ba`):
  ordered Venus batches/background/upload commands, shared atlas handle and
  deferred writes, backend-tagged `Presentation`, revision fingerprints.
  Mali display remains explicitly disabled/fail-closed pending a production
  display backend and physical evidence.
- P4 integrated at `f544d051` (GPUI `be812dac`, display `abdec64f`/`03b077c3`,
  rio `d7012d6c`): Mali display-release ownership and `FrameSwapchain`
  integration, V3D single-buffer fail-closed, bounded `FrameScheduler` and
  `PresentQueue`, VOP2 full-frame API, state-change scheduling in rio.
- P5 integrated at `d33cbf0a` (GPUI `e3ac38ca`, rio `2f18f045`): explicit
  Layout -> Prepaint -> Paint API in r9-gpui and production rio presenters
  (FullScenePresenter, V3dDesktop/MaliDesktop, GpuiCompositor/RioScenePresenter)
  with phase gates, hitboxes, retained state, complete Scene emission.
- P6 integrated at `1725710a` (GPUI `b9413460`, rio `5c4dfec1`); host
  performance/memory evidence recorded. Final standard checks pass twice
  (`20397e80` updated the stale boot timing gate). All three implementation
  worktrees removed; physical hardware gates remain pending.
- No model files or proprietary artifacts were changed or downloaded; no
  `port/src` files were changed.
