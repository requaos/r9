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
| P5 frame pipeline | Every scheduled frame follows Layout → Prepaint → Paint with retained application state and a complete Scene | PASS (host/software) | 2026-12-24 `d33cbf0a` — GPUI `e3ac38ca` pipeline + 8 tests; rio `2f18f045` phase gate in FullScenePresenter, V3D/Mali desktop, GpuiCompositor/RioScenePresenter; rio 428 passed, full_frame 14/14, phase tests 3/3; physical hardware pending |
| P6 sustained load | Occlusion, sweep, resize, cursor, text, GUI, atlas eviction, reset/fallback/recovery, and memory pressure pass | PASS (host mock/oracle) | 2026-12-24 `1725710a` — r9-gpui 166 passed (300-frame software/Mali, 60-frame V3D, 2000 evict cycles); rio 431 passed (120-frame software/V3D/Mali, 50/52 oracle samples); physical hardware pending |
| P6 performance | p50/p95/p99 frame times and memory are recorded; no unverified 120 FPS claim | PASS (host measurements; physical pending) | 2026-12-24 `b37c2f67`/`1725710a` — logs `target/gates/rio-gpui-full-scene/p6-{gpui,rio}-metrics.log`; debug-build host metrics only, no 120 FPS claim |
| Evidence hygiene | Affected tests pass twice; completed worktrees are removed; no duplicate assets remain | PASS (host checks) | 2026-12-24 `20397e80` — all standard affected checks pass twice (logs `final-*`); three worktrees removed; 72 unrelated worktrees untouched; no model/test assets added |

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
| Board / backend | Pending — no physical Orange Pi 5 Pro/V3D/VOP2/HDMI/Mali/Venus run performed |
| r9 commit | Pending — no physical run recorded |
| Kernel config and features | Pending |
| Display mode / refresh | Pending |
| GPU/NPU clock and firmware state | Pending |
| Test command | Pending (host checks only: `cargo test` r9-gpui/rio/drivers/port, `cargo xtask ...`) |
| Result | Pending physical; host mock/packet rows above pass |
| Peak memory | Pending physical; host logical peaks recorded above |
| p50/p95/p99 frame times | Pending physical; host debug metrics recorded above |
| Tearing / stale pixels / clipping errors | Pending physical; host oracle checks pass |
| Pending flips / release errors | Pending physical; host ownership checks pass |
| Raw log | Pending physical; host logs under `target/gates/rio-gpui-full-scene/` |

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

## P5 evidence (2026-12-24)

Commits integrated at `d33cbf0a`:
- `e3ac38ca` r9-gpui: explicit Layout/Prepaint/Paint frame pipeline
- `2f18f045` rio: run explicit layout prepaint paint phases in production presenters

Results (logs `target/gates/rio-gpui-full-scene/p5-{gpui,rio}.log`):
- r9-gpui twice: 161 passed, 0 failed, 1 ignored; 8 frame-pipeline tests cover
  complete layout geometry/stacking/clips, hitboxes, shared TextPainter/atlas
  text updates, complete scene paint, idle skip, phase ordering, depth-1
  scheduling.
- rio twice: 428 passed, 0 failed, 1 ignored; `full_frame` 14/14,
  `frame_phases` 3/3, V3D/Mali desktop phase-order/idle/pointer-only tests pass.
  Production `FullScenePresenter`, `V3dDesktop`/`MaliDesktop` and
  `GpuiCompositor`/`RioScenePresenter` run explicit Layout -> Prepaint -> Paint
  phases; `LegacyPresenter` remains reference-only.
- No Taffy/CSS or unsafe code added; physical V3D/Mali/VOP2 hardware evidence
  remains pending.

## P6 evidence (2026-12-24)

GPUI commit `b9413460` (integrated `b37c2f67`): sustained 300-frame software and
Mali mock runs, 60-frame V3D mock run, atlas eviction/memory pressure and
recovery/fallback/reset tests; 166 passed, 0 failed, 1 ignored twice. It fixed
stale TextPainter atlas cache after eviction, software polychrome opacity, and
software shared-atlas upload draining. Host metrics
(`target/gates/rio-gpui-full-scene/p6-gpui-metrics.log`):

- `P6_METRICS backend=mali_mock samples=300 p50_us=55.7 p95_us=73.9 p99_us=124.5 peak_logical_bytes=10677250 peak_bo_bytes=5433600 peak_pending_uploads=22 peak_pending_upload_bytes=1683 peak_scene_primitives=65 peak_job_words=1665`
- `P6_METRICS backend=software_framebuffer samples=300 p50_us=1592.7 p95_us=2249.1 p99_us=2513.5 peak_logical_bytes=144898 peak_bo_bytes=0 peak_pending_uploads=22 peak_pending_upload_bytes=1683 peak_scene_primitives=65`

These are debug-build host mock/CPU timings, not hardware refresh/FPS claims.

Rio commit `5c4dfec1` (integrated `1725710a`): sustained 120-frame software,
Mali mock, and V3D mock runs with textured/overlapping windows, occlusion,
menu/sweep/resize/cursor/text/GUI updates/exits, atlas bounds, idle checks,
fallback/recovery/reset; 51/51 lib tests (2 P6 metrics tests) and P6 test binary
pass; full rio suite 431 passed, 0 failed, 1 ignored twice. It fixed stale GUI
atlas tile reclamation after client exit/removal, stale cached GUI tiles after
non-drag geometry changes, missing settled drag-refresh scheduling, and
needs_refresh clearing on in-place updates. Rio metrics
(`target/gates/rio-gpui-full-scene/p6-rio-metrics.log` and test runs):

- `RIO_P6_METRICS backend=software_full_scene samples=120 p50_us=621.0 p95_us=1582.8 p99_us=1755.5 peak_logical_bytes=3145788 peak_pending_uploads=0 peak_scene_primitives=4 peak_pending_upload_bytes=0 idle_frames=10 oracle_samples=52 resize_frames=2 gui_updates=9`
- `RIO_P6_METRICS backend=mali_mock samples=120 p50_us=24.0 p95_us=141.9 p99_us=152.2 peak_logical_bytes=14355392 peak_pending_uploads=31 peak_scene_primitives=480 peak_pending_upload_bytes=179136 peak_bo_bytes=8933376 peak_atlas_tiles=53 idle_checks=10 oracle_samples=50 resize_frames=2 full_refresh_checks=6 discard_checks=2`
- `RIO_P6_METRICS backend=v3d_mock samples=120 p50_us=206.5 p95_us=591.5 p99_us=628.6 peak_logical_bytes=12131264 peak_pending_uploads=31 peak_scene_primitives=480 peak_pending_upload_bytes=179136 peak_bo_bytes=6709248 peak_atlas_tiles=53 idle_checks=10 oracle_samples=50 resize_frames=2 full_refresh_checks=6 discard_checks=2`

Repeated metric capture on the integration tree gave software/Mali/V3D p50
621/24/202 µs, p95 1583/142/575 µs, p99 1756/152/626 µs (host variance only).
All values are debug-build host mock/CPU timings, not physical hardware or
refresh-rate claims.

## P6 physical evidence status

The physical evidence template above remains **pending** for every row: no
physical Orange Pi 5 Pro, V3D, VOP2/HDMI, Mali, or Venus hardware run was
performed in this environment. Host mocks and device-packet oracles do not
satisfy physical acceptance. Known non-OPi partial scanout paths remained at that time in
`aarch64/src/platform/raspi4b/board.rs` and virtio-gpu `scanout_flush_rect`
(`aarch64/src/platform/virt/pci.rs`, `x86_64/src/platform/q35/pci.rs`); they
were removed by the 2026-12-25 consolidation recorded below.

- No model files or proprietary artifacts were changed or downloaded.

## Final verification (2026-12-24)

All standard affected checks were run twice on the integration tree. First
`cargo xtask test` passes exposed a stale `xtask/tests/boot_startup.rs` literal
(`render_damaged`); commit `20397e80` updated it to the phased V3D Paint call
`self.presenter.render(&prepaint.scene)?;`, and both subsequent runs passed.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml` | PASS 166/0/1 ignored | PASS 166/0/1 ignored |
| `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml` | PASS 431/0/1 ignored | PASS 431/0/1 ignored |
| `cargo test -p drivers` | PASS 834/0 | PASS 834/0 |
| `cargo test -p port` | PASS 1368 passed/0 failed/4 ignored | PASS same |
| `cargo xtask check` | PASS (exit 0) | PASS (exit 0) |
| `cargo xtask clippy` | PASS (exit 0; existing warnings) | PASS (exit 0) |
| `cargo xtask test` | PASS (exit 0 after `20397e80`) | PASS (exit 0) |
| `cargo xtask test-9p` | PASS (exit 0; 8 pin tests) | PASS (exit 0) |
| `cargo xtask test-user` | PASS (exit 0; 20 core tests) | PASS (exit 0) |
| `cargo xtask build --arch aarch64 --config orangepi5pro` | PASS (exit 0) | PASS (exit 0) |
| `git diff --check` | PASS | PASS |

Hygiene: all three implementation worktrees (`r9-wt-rio-full-scene`,
`r9-wt-gpui-full-scene`, `r9-wt-display-full-scene`) were clean and their
commits reachable from their branches and `main`, then removed with
`git worktree remove`; 72 unrelated pre-existing worktrees were untouched. No
duplicate assets/model files were added; raw final logs are under
`target/gates/rio-gpui-full-scene/final-*.log`.

Limitations: all acceptance evidence is host mock, software framebuffer, or
device-packet oracle except the aarch64 cross-build; physical V3D, Mali, Venus
and Orange Pi VOP2/HDMI pixel/scanout/vblank/release gates remain pending.
Mali production display remains explicitly fail-closed. No `port/src` files
were changed (no owner approval stop required), and `port/src/devdraw.rs`'s
dirty hint is ignored by full-frame VOP2/SimpleFB paths.

## Non-OPi full-frame scanout consolidation (2026-12-25)

Branch `fix/non-opi-full-frame-scanout`, rebased on main `d6338002` (not merged
or pushed). Commits:

- `89ee4b64` display: add complete-frame scanout flush contract
- `ef5c0d85` raspi4b: scan out complete frames on every flush
- `b1f2820b` virtio-gpu: present complete frames on virt scanout
- `73db542e` virtio-gpu: present complete frames on q35 scanout

Contract: every presentation is a complete-frame replacement. The devdraw
flush hook's `Option<Rect>` remains an API-compatible scheduling/diagnostic
hint only; `GpuBackend::scanout_flush_rect` keeps its API and documents that it
ignores the hint, delegating to the shared `port::devgpu::flush_scanout_frame`
helper for the desktop virtio-gpu backends. raspi4b's `fb_scanout_copy` ignores
the hint while preserving pitch handling, packed conversion, volatile writes,
and the final `dsb sy`.

Host-mock evidence:

- `cargo test -p port --test devgpu_scanout_frame_test`: 4 passed. Covers
  `None`/tiny/disjoint/empty/out-of-bounds hints, exact B8G8R8A8 conversion,
  stride padding, full `GpuRect` and byte range, zero-sized frames, size
  mismatch clipping, invalid backing rejection, and resize followed by a
  complete new-mode frame.
- `cargo test -p drivers`: 834 passed; full-frame PresentQueue/VOP2/SimpleFB
  and VirtIO-GPU/Venus tests preserved.
- `cargo test -p port --lib --tests`: passed; `cargo xtask test`: passed.
- `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml`: passed;
  `cargo test --manifest-path sys/src/lib/r9-venus/Cargo.toml`: 24 passed.
- raspi4b platform host tests (`platform="raspi4b"`,
  `fb_scanout_tests`): 2 passed. Proves tiny/empty/out-of-bounds hints copy
  every in-bounds pixel including sentinels outside the hint, pitch padding
  untouched, packed conversion, zero/mismatched sizes and bad regions safe.
- aarch64 virt platform host tests (`platform="virt"`, `dev_gpu`,
  `gpu_scanout_tests`): 4 passed. Covers identical hint invariance on the
  platform wrapper, conversion/stride/padding, full `GpuRect` plus transfer
  offset/first byte and flush rect/last byte range, zero/mismatched frames,
  and resize to a new mode.
- q35 platform host tests (`gpu_scanout_tests` in
  `x86_64/src/platform/q35/pci.rs`) mirror the virt suite. They were added
  and the production q35gpu kernel build/clippy pass on the arm64 Darwin host;
  the x86_64 host unit-test target has no x86_64 host std on this machine, so
  their execution awaits an x86_64 host CI leg.
- `cargo xtask clippy --arch aarch64 --config raspi4b`,
  `--config virtgpu`, and `--arch x86-64 --config q35gpu`: passed (existing
  warnings only). Cross-builds `cargo xtask build` for `raspi4b`, `virtgpu`,
  and `q35gpu`: passed.

QEMU evidence (aarch64/virt 2D device, TCG):

- `gates/gpu/gpu-smoke.sh`: PASS, serial capture
  `target/gates/gpu/gpu-aarch64.log` with `virtio-gpu: 2D scanout 1280x800
  bound`, `devdraw: #i client 1 screen 1280x800 draw 64x64 flush ok`, and
  `gpu: boot check PASS`.
- QMP `screendump` capture `target/gates/gpu/virt-full-frame.ppm` (1280x800,
  25,125 white pixels, 24,156 of them outside the 64x64 dirty hint region) and
  serial `target/gates/gpu/virt-screendump-serial.log`.
- x86_64/q35 QEMU gate skipped with `GATE-VENUE`: the q35 GRUB ISO channel
  needs an x86_64-linux host (`grub-mkrescue`/r9-iso-builder); no q35 QEMU
  run was performed on this Darwin arm64 host.
- No physical Raspberry Pi 4B or other hardware validation was performed;
  raspi4b evidence is host-mock plus aarch64 kernel cross-build only.

Remaining partial scanout seams that are not presentation paths:

- `GpuBackend::scanout_store`/`scanout_show` and `readback_rows`
  (`port/src/devgpu.rs`) copy a source rectangle from a mapped blob into the
  scanout for the host-blit / Venus readback composition path. They are
  explicitly documented as not the devdraw presentation path; the following
  devdraw flush presents the complete frame.
- `devdraw`'s `flush_bounds`/`pending_flush` still compute and pass the dirty
  hint for scheduling/diagnostics, but no flush hook narrows presentation on
  it.
- `drivers/src/display/present.rs` damage helpers and `present_tests` remain
  scheduling/diagnostic utilities; `FrameSubmission` carries no damage and
  every `FlipTarget::queue_flip` presents a complete `FlipSurface`.
