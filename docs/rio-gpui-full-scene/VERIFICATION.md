# rio + GPUI full-scene verification log

All implementation and physical rows begin pending. Host mocks and synthetic
fixtures do not satisfy physical acceptance rows. Record exact commits, commands,
hardware configuration, memory/frame-time measurements, and limitations for every result.

## Acceptance matrix

| Gate | Required evidence | Status | Date / commit / evidence |
|---|---|---|---|
| P0 production map | V3D → Mali → CPU priority and `RioScenePresenter` test-only status are documented | PASS (host/docs) | 2026-12-24 `91c8dd02` — `docs/rio-gpui-full-scene/PRODUCTION-WIRING.md` |
| P0 RED oracles | Alternating disjoint VOP2 damage, software removed content/empty scenes, background, ordering, clipping, atlas, double presentation, revision, and pending flips fail as expected | PASS (RED host/packet) | 2026-12-24 `facfc9b3` — 2 VOP2 + 1 PresentQueue + 3 rio + 18 r9-gpui RED failures reproduced; logs `target/gates/rio-gpui-full-scene/p0-{display,rio,gpui}-red.log`; physical gates pending |
| P1 software frames | Background, clipping, removed content, and complete upload match a from-scratch oracle | PASS (host/packet) | 2026-12-24 `7d486134` — 16/26 full_scene_contracts pass (all software/SharedDisplay/Mali/V3D baseline tests); 131 passed overall, 10 expected P2/P3 RED remain; physical gates pending |
| P1 VOP2 | Alternating disjoint updates never revert; complete back-buffer copy and vblank/release ordering pass | PASS (host mock + build) | 2026-12-24 `cf506b27` — 830 passed, 1 expected P2 RED; VOP2 12/12; aarch64 orangepi5pro with vop2/rockchip-hdmi features builds; physical scanout pending |
| P2 production presenter | `Native.present` uses `FullScenePresenter`; no legacy damage presenter or partial scanout remains | PASS (host/packet) | 2026-12-24 `7f0d974b` — rio 415 passed/1 ignored twice; `full_frame` 12/12 including one-full-upload/show and idle zero-ops; physical gates pending |
| P2 full-frame API | `FrameSubmission`/`FlipTarget` are full-frame operations; `present_damage` and per-rectangle `show` are absent from production | PASS (host/build) | 2026-12-24 `2b065535` — `ff5b6f2e`/`b2789561` drivers 831/831 pass; `02864251` removes Mali present_damage; aarch64 OPi build passes; physical gates pending |
| P3 ordering | Interleaved primitives remain back-to-front on every backend | PASS (host/packet) | 2026-12-24 `bae1bbba` — ordered consecutive-family batches, full-target Venus background draw first, interleaved order oracle passes; physical GPU pixels pending |
| P3 atlas | Shared ownership, real upload commands, correct GPU pixels, and safe write lifetime pass | PASS (host/packet) | 2026-12-24 `bae1bbba` — one shared `SharedGlyphAtlas` across TextPainter/Mali/V3D/Venus; copy commands + staged bytes verified; deferred writes wait earlier fences; physical GPU pixels pending |
| P3 presentation identity | No double flip and no V3D GPU VA passed as a Venus resource ID | PASS (host mock) | 2026-12-24 `bae1bbba` — `Presentation` enum; R9Window bind-gpu only for VenusResource; Mali/V3D native single flip; V3D VA never published; physical gates pending |
| P3 revision | Primitive changes invalidate reliably without manual revision omissions | PASS (host mock) | 2026-12-24 `bae1bbba` — primitive content fingerprints in CompositionTracker; P0 revision tests pass |
| P3 Mali | Production display backend works or remains explicitly disabled; no mock-only success claim | PASS (explicit fail-closed) | 2026-12-24 `bae1bbba` — production MaliDisplayBackend unpublished; namespace requires display mode/present + bound context, factory fails closed to NoGpu; physical hardware pending |
| P4 vsync | No tearing, active-front overwrite, or avoidable pending-flip error; display-release ownership and bounded queues pass | PASS (host mock/build) | 2026-12-24 `f544d051` — r9-gpui 153 passed; drivers 834 passed; rio 419 passed; Mali display-release waits + swapchain slots, V3D single-buffer guard, bounded scheduler/present queue, state-change scheduling; physical vblank/release pending |
| P5 frame pipeline | Every scheduled frame follows Layout → Prepaint → Paint with retained application state and a complete Scene | PARTIAL (GPUI done; rio integration pending) | 2026-12-24 `e3ac38ca` — explicit `FrameLayout`/`Prepaint`/`Paint` pipeline, 8 host tests (161 passed); rio P5 next |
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

## P1 evidence (2026-12-24)

Commits integrated at `d06aa23b`:
- `7d486134` r9-gpui: render complete software frames with full-frame upload
- `cf506b27` display: copy complete VOP2 frames and coalesce pending flips

Results (raw logs `target/gates/rio-gpui-full-scene/p1-{gpui,display,rio}.log`):
- r9-gpui twice: 131 passed, 10 failed (only P2/P3 RED contracts), 1 ignored.
- drivers twice: 830 passed, 1 failed (only P2 `p0_red_full_frame_present_target_damage_contract`).
- rio: all existing tests pass; 3 P0 legacy-presenter RED contracts remain for P2.
- `cargo xtask build --arch aarch64 --config orangepi5pro` and with
  `--features board-orangepi5pro,drv-vop2,drv-rockchip-hdmi`: PASS.
- Physical VOP2/HDMI scanout/vblank/release and physical V3D/Mali/Venus pixels
  remain pending; host mocks and packet oracles do not satisfy them.

## P2 evidence (2026-12-24)

Commits integrated at `2b065535`:
- `7f0d974b` rio: present complete frames with production FullScenePresenter
- `02864251` r9-gpui: remove Mali damage presentation path
- `ff5b6f2e` display: make present queue full-frame only
- `b2789561` display: copy complete simplefb frames on scanout

Results (raw logs `target/gates/rio-gpui-full-scene/p2-{rio,gpui,display}.log`):
- rio twice: 415 passed, 0 failed, 1 ignored (31 binaries); `full_frame` 12/12.
  Production `serve`/`Native::present`/session view use `FullScenePresenter`;
  legacy `LegacyPresenter` remains reference-only for comparison tests.
- drivers twice: 831 passed, 0 failed. `FrameSubmission`/`FlipTarget` no longer
  carry damage; simplefb copies complete frames; aarch64 OPi5Pro+VOP2+HDMI
  cross-build passes.
- r9-gpui: 131 passed, 10 failed (only P3 RED contracts), 1 ignored.
- Physical V3D/Mali/VOP2/Mali-display evidence remains pending; host mocks and
  packet oracles do not satisfy physical gates.

## P3 evidence (2026-12-24)

Commits integrated at `f103e8f9`:
- `bae1bbba` r9-gpui: fix scene ordering, atlas sharing, presentation identity, and revisions
- `1859c2ba` rio: adapt to GPUI P3 shared atlas and presentation identity

Results (raw logs `target/gates/rio-gpui-full-scene/p3-{gpui,rio}.log`):
- r9-gpui twice: 147 passed, 0 failed, 1 ignored; `full_scene_contracts` 30/30.
- rio twice: 415 passed, 0 failed, 1 ignored (31 binaries); production atlas
  operations all go through presenters' shared atlas handle; no rio
  TextPainter/independent atlas.
- Device-packet limitations: existing `r9-venus` wire copy command has no
  offset/destination-rect fields; staging offsets are recorded in
  `VenusFrame::upload_offsets`, copies carry bound staging object, image and
  extent, and exact offset/rect copies require a future `r9-venus` wire
  extension. Physical GPU pixels/vblank/scanout remain pending.
- Mali presentation remains explicitly disabled/fail-closed; all Mali/V3D
  evidence is host mock or device-packet oracle.

## P4 evidence (2026-12-24)

Commits integrated at `f544d051`:
- `be812dac` r9-gpui: display-release ownership, active-front guard, bounded frame scheduler
- `abdec64f` orangepi5pro: explicit Mali display fail-closed status
- `03b077c3` display: bounded present queue and VOP2 full-frame API cleanup
- `d7012d6c` rio: Mali release mock adaptation and state-change frame scheduling

Results (logs `target/gates/rio-gpui-full-scene/p4-{gpui,display,rio}.log`):
- r9-gpui twice: 153 passed, 0 failed, 1 ignored; new release/single-buffer/scheduler tests.
- drivers twice: 834 passed, 0 failed; 13 VOP2 tests, 14 present tests; aarch64
  OPi5Pro+VOP2+HDMI and drv-mali builds pass.
- rio twice: 419 passed, 0 failed, 1 ignored; full_frame 13/13, fail-closed
  release-unavailable Mali tests and frame-scheduler coalescing/idle tests pass.
- Mali presentation remains explicitly fail-closed: platform logs
  `MALI_DISPLAY_FAIL_CLOSED_REASON` and never publishes a display backend;
  production namespace `wait_display_release` fails closed.
- Physical vblank IRQ timing, scanout release, V3D/Mali/VOP2 pixels remain
  pending; `port/src/devdraw.rs` dirty hint remains unedited (ignored by VOP2
  and SimpleFB full-frame paths), and non-OPi display dirty paths
  (raspi4b/virt/q35) remain outside this workstream's scope.

## Current baseline

- P0-P4 complete; P5 GPUI explicit pipeline landed, rio P5 integration next.
- Production rio uses full-scene presentation and state-change scheduling;
  CPU software, VOP2, SimpleFB and GPUI presenters render complete frames with
  ordered primitives, clips, backgrounds, shared atlases, backend-tagged
  identity, revision fingerprints, release ownership and bounded queues.
- No model files or proprietary artifacts were changed or downloaded.
