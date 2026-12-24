# rio + GPUI full-scene verification log

All implementation and physical rows begin pending. Host mocks and synthetic
fixtures do not satisfy physical acceptance rows. Record exact commits, commands,
hardware configuration, memory/frame-time measurements, and limitations for every result.

## Acceptance matrix

| Gate | Required evidence | Status | Date / commit / evidence |
|---|---|---|---|
| P0 production map | V3D → Mali → CPU priority and `RioScenePresenter` test-only status are documented | PASS (host/docs) | 2026-12-24 `91c8dd02` — `docs/rio-gpui-full-scene/PRODUCTION-WIRING.md` |
| P0 RED oracles | Alternating disjoint VOP2 damage, software removed content/empty scenes, background, ordering, clipping, atlas, double presentation, revision, and pending flips fail as expected | PASS (RED host/packet) | 2026-12-24 `facfc9b3` — 2 VOP2 + 1 PresentQueue + 3 rio + 18 r9-gpui RED failures reproduced; logs `target/gates/rio-gpui-full-scene/p0-{display,rio,gpui}-red.log`; physical gates pending |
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

## P0 baseline evidence (2026-12-24)

Commits integrated into `main` at `facfc9b3`:

- `91c8dd02` docs: record full-scene plan and P0 production wiring map
- `6bd04f86` display: add P0 full-scene RED contract tests
- `c5e6bb5e` rio: add full-frame oracle scenarios and legacy presenter RED contract
- `d753487f` r9-gpui: add full-scene oracle harness and P0 RED contracts

Baseline commands and results (logs under `target/gates/rio-gpui-full-scene/`):

| Command | Result |
|---|---|
| `cargo test -p drivers display::vop2_tests::p0_red -- --nocapture` | FAIL as expected: alternating disjoint damage corrupts 1024/2048 pixels per flip; queue_flip while pending returns `Err("vop2: flip already pending")` |
| `cargo test -p drivers display::vop2_tests::baseline_vop2_display_release_ownership_and_fence_timing -- --exact` | PASS (host baseline ownership oracle) |
| `cargo test -p drivers -- --skip p0_red` | PASS 827 tests |
| `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml --test full_frame -- --nocapture` | 9 PASS, 3 FAIL as expected: legacy Presenter emits partial upload/show per damage rect and zero uploads on pointer-only move; 7 oracle scenarios match from-scratch renders |
| `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml --test full_scene_contracts -- --nocapture` | 8 PASS, 18 FAIL as expected: software background/clips/removal, SharedDisplay full upload, Venus background/order/upload, split text/presenter atlases, R9Window double presentation/GPU-VA namespace, revision miss; Mali/V3D packet clear/order/clip oracles pass |
| `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml --test full_scene_contracts` (repeat) | same 8 PASS / 18 FAIL baseline |

Test classifications recorded in source comments and `PRODUCTION-WIRING.md`:
P0 tests are host mocks or device-packet oracles; physical V3D/Mali/Venus/VOP2
hardware gates remain pending and are not claimed satisfied.

## Current baseline

- P0 complete; no production implementation phase has landed yet.
- V3D already performs full-target clears; Mali scene compilation is complete but
  its production display backend is incomplete.
- CPU `/dev/draw` is damage-driven, and VOP2 has an alternating-buffer stale-pixel
  defect reproduced by the P0 oracle.
- No code, tests, model files, or proprietary artifacts were changed or downloaded
  outside the P0 test harnesses and documentation.
