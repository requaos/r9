# rio + GPUI full-scene verification log

All implementation and physical rows begin pending. Host mocks and synthetic
fixtures do not satisfy physical acceptance rows. Record exact commits, commands,
hardware configuration, memory/frame-time measurements, and limitations for every result.

## Acceptance matrix

| Gate | Required evidence | Status | Date / commit / evidence |
|---|---|---|---|
| P0 production map | V3D → Mali → CPU priority and `RioScenePresenter` test-only status are documented | Pending | — |
| P0 RED oracles | Alternating disjoint VOP2 damage, software removed content/empty scenes, background, ordering, clipping, atlas, double presentation, revision, and pending flips fail as expected | Pending | — |
| P1 software frames | Background, clipping, removed content, and complete upload match a from-scratch oracle | Pending | — |
| P1 VOP2 | Alternating disjoint updates never revert; complete back-buffer copy and vblank/release ordering pass | Pending | — |
| P2 production presenter | `Native.present` uses `FullScenePresenter`; no legacy damage presenter or partial scanout remains | Pending | — |
| P2 full-frame API | `FrameSubmission`/`FlipTarget` are full-frame operations; `present_damage` and per-rectangle `show` are absent from production | Pending | — |
| P3 ordering | Interleaved primitives remain back-to-front on every backend | Pending | — |
| P3 atlas | Shared ownership, real upload commands, correct GPU pixels, and safe write lifetime pass | Pending | — |
| P3 presentation identity | No double flip and no V3D GPU VA passed as a Venus resource ID | Pending | — |
| P3 revision | Primitive changes invalidate reliably without manual revision omissions | Pending | — |
| P3 Mali | Production display backend works or remains explicitly disabled; no mock-only success claim | Pending | — |
| P4 vsync | No tearing, active-front overwrite, or avoidable pending-flip error; display-release ownership and bounded queues pass | Pending | — |
| P5 frame pipeline | Every scheduled frame follows Layout → Prepaint → Paint with retained application state and a complete Scene | Pending | — |
| P6 sustained load | Occlusion, sweep, resize, cursor, text, GUI, atlas eviction, reset/fallback/recovery, and memory pressure pass | Pending | — |
| P6 performance | p50/p95/p99 frame times and memory are recorded; no unverified 120 FPS claim | Pending | — |
| Evidence hygiene | Affected tests pass twice; completed worktrees are removed; no duplicate assets remain | Pending | — |

## Standard affected checks

Run only affected checks, twice without accumulating worktrees:

```sh
cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml
cargo test -p drivers
cargo test -p port
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
cargo xtask build --arch aarch64 --config orangepi5pro
git diff --check
```

Raw logs belong under `target/gates/rio-gpui-full-scene/`. Prune superseded logs
with each phase and summarize the final result here.

## Required regression scenarios

- Empty scene and removed primitives.
- `Scene.background` on every backend.
- Alternating disjoint VOP2 damage compared with a full-frame oracle after every flip.
- Pointer-only movement and cursor restoration.
- Resize, style change, focus, stacking, close, and GUI exit.
- Interleaved quads, shadows, text, and sprites in back-to-front order.
- Occlusion and every primitive clip.
- Shared text/presenter atlas identity and actual GPU upload pixels.
- `R9Window` single presentation with backend-tagged identifiers.
- Revision-free content changes and atlas eviction.
- Pending flips, active-front protection, reset, fallback, and recovery.

## Physical evidence template

| Field | Value |
|---|---|
| Board / backend | Pending |
| r9 commit | Pending |
| Kernel config and features | Pending |
| Display mode / refresh | Pending |
| GPU/NPU clock and firmware state | Pending |
| Test command | Pending |
| Result | Pending |
| Peak memory | Pending |
| p50/p95/p99 frame times | Pending |
| Tearing / stale pixels / clipping errors | Pending |
| Pending flips / release errors | Pending |
| Raw log | Pending |

## Current baseline

- No implementation or physical acceptance has been recorded.
- V3D already performs full-target clears; Mali scene compilation is complete but
  its production display backend is incomplete.
- CPU `/dev/draw` is damage-driven, and VOP2 has a plausible alternating-buffer
  stale-pixel defect.
- No code, tests, model files, or proprietary artifacts were changed or downloaded.
