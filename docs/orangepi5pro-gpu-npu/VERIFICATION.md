# Orange Pi 5 Pro GPU/display/NPU verification log

**Date:** 2026-12-23
**Program:** [README.md](README.md) · **Status:** [STATUS.md](STATUS.md)

Host tests prove the portable cores, configuration plumbing, and userland
seams only. They do not establish hardware completion. Physical Orange Pi 5
Pro evidence is required for final completion and is recorded separately
below; every physical row remains **pending / physical**.

## Verification protocol

For every phase:

1. Commit RED tests first.
2. Implement the tracer.
3. Expand to the phase's complete positive and negative test matrix.
4. Run relevant host tests twice from clean worktrees.
5. Run, as applicable:

   ```text
   nix develop -c cargo xtask check
   nix develop -c cargo xtask clippy
   nix develop -c cargo xtask test
   nix develop -c cargo xtask test-9p
   nix develop -c cargo xtask test-user
   git diff --check
   ```

6. Run affected standalone crate tests for `drivers`, `port`, `r9-gpui`, and
   `r9-infer`.
7. Run the Orange Pi build with each relevant feature independently enabled
   and with all new features disabled. Check that unwanted drivers are absent
   from the ELF.
8. Document new unsafe sites in `UNSAFE-AUDIT.md` and update `HowItWorks.md`
   when behavior lands.
9. Record physical Orange Pi evidence separately from host mocks, including
   monitor model/EDID, mode, kernel config, firmware hash, and test outcome.
10. Obtain required owner approval for `port/src` changes before integration.
    Do not push without explicit approval.

## Host-side verification log

Linear main commit ranges (all RED tests committed before implementation):
P0 registry `bfb557c1`..`6d3d451d`, firmware `dc788f48`, `9959b534`, FDT
`77d86d57`..`edf201d9`, namespace `6cfc6d5a`, `d90fbacb`; P1 cores
`45d3a318`..`4e6c968d` plus bring-up `05b347db`..`55151a66`; P2 Mali core
`b4945e41`..`e55eb09c`, GPUI `bca4d822`, `c8937dde`, platform
`043475f9`..`acea3d27`; P3 drivers `76108b9f`..`ffebab8e`, rio
`efac216e`..`9b7b5b2c`; P4 `91bd12e0`..`f7e54625` and boot power hold
`1e68d5bb`; P5 NPU `416b366b`..`ff16a301` and `r9-infer` `862157c3`,
`d1fcb28a`.

| ID | Scope | Command / check | Result | Date | Notes |
|---|---|---|---|---|---|
| P0-REG-1 | Registry/features | `cargo test -p drivers`; `r9-nixcfg` suite; feature-independent `cargo check` | PASS | 2026-12-23 | Capability-tagged registry; six flags default-off; Nix normalizedSpec default-off; all feature combinations compile |
| P0-FW-1 | Firmware packaging | `firmware/mali/check.sh`, `sha256sum -c`, Nix package build | PASS | 2026-12-23 | CSF `a27847ea…2405b` (282624 B), EULA `ebedc86d…12f6d`, install paths/hash verified; no `libmali`/`librknnrt` |
| P0-FDT-1 | FDT inventory | `cargo test -p drivers rk3588_accel` twice | PASS | 2026-12-23 | 9 tests; pure parse/no MMIO/clock/reset/power writes; malformed refs safe |
| P0-NS-1 | Namespace/NPU isolation | `cargo test -p port`; namespace/backend/scanout suites; `--features test-support` | PASS | 2026-12-23 | Owner approved `port/src` diff; constructed forbidden NPU requests fail; owner/lifetime/cross-context tests pass |
| P1-CORE-1 | EDID/VOP2/HDMI cores | `cargo test -p drivers`; feature checks `drv-vop2`/`drv-rockchip-hdmi`; bring-up mock tests | PASS | 2026-12-23 | 1080p60/1440p/4K timing and mock flips/vblank/no-reuse; DDC/HPD/link/PHY timeouts; CRU/PMU/reset helper 11 tests; multi-page below-DMA-limit scanout buffer + cache sync |
| P1-PLAT-1 | Orange Pi native HDMI probe | `cargo check -p aarch64` off/single/both feature and board combos | PASS (compile only) | 2026-12-23 | Fail-closed on bring-up failure; swaps `#i` hook only after full success; physical bring-up pending |
| P2-CORE-1 | Mali CSF/MMU/shader | `cargo test -p drivers` twice; `drv-mali` and all-off builds | PASS | 2026-12-23 | Pinned firmware validation, MMU/BO lifetime, queues/rings/doorbells/timeline/reset, Valhall descriptors/stream, `MaliBackend`; V3D/Venus tests unchanged |
| P2-GPUI-1 | `MaliPresenter` | `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml` twice | PASS | 2026-12-23 | Atlas text/clipping/blending/polychrome/shadows, namespace transport, fallback; 11 + 5 new tests; V3D/Venus unchanged |
| P2-PLAT-1 | Orange Pi Mali glue | `cargo test -p drivers`; `aarch64` feature checks; ELF symbol checks | PASS (host/compile) | 2026-12-23 | GPU PD/clock/reset 11 tests; firmware validation before MMIO; no boot firmware source yet; fail-closed preserves SimpleFB |
| P3-DRV-1 | dma-buf/present core | `cargo test -p drivers` twice; feature checks | PASS | 2026-12-23 | Linear XRGB8888 only, per-device opaque mappings, cross-context denial, fences/cache sync; double/triple buffering, GPU-fence flips, no reuse before release, damage/software cursor/CPU recovery; 20 new tests |
| P3-RIO-1 | rio composition | `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml`; rio suite | PASS | 2026-12-23 | Occlusion, sweep, resize, damage coalescing, cursor/no-trail, sustained composition, Mali multi-target/recovery, software fallback; 16 r9-gpui + 7 rio P3 tests |
| P4-CORE-1 | DP TX/LT8711UXD cores | `cargo test -p drivers` twice; `drv-rockchip-dp`/`drv-lt8711uxd`/both/all-off | PASS | 2026-12-23 | AUX/DPCD, 2-lane training fallback, scrambling, HPD/re-probe, DPMS/suspend/resume, safe mode, dual output, bridge power/HPD/EDID/recovery; 20 DP + 12 bridge tests |
| P4-PLAT-1 | LT8711UXD boot power hold | `cargo check -p aarch64` single/board/default | PASS (compile only) | 2026-12-23 | GPIO3_PC2 active-high hold from boot; DP0/USBDP/VP1 platform glue still pending |
| P5-CORE-1 | Rocket NPU driver/glue | `cargo test -p drivers` twice; `drv-rknn`/all-off; `aarch64` checks; ELF symbols | PASS (host/compile) | 2026-12-23 | 35 NPU tests; compute-only seams; bounded ownership/queues/fences/timeout/drain; publishes `#G/npu`; no display path |
| P5-INFER-1 | `RknnBackend` | `cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml` twice | PASS | 2026-12-23 | 15 NPU tests; persistent tensor/model residency; stage-level jobs; numeric parity/fallback; no display/presenter code |
| P0-PHYS-1 | Physical Orange Pi 5 Pro | Full physical evidence set | Pending physical | — | No hardware run recorded; host mocks do not satisfy this entry |
| P1-PHYS-1..P5-PHYS-1 | Physical P1–P5 gates | Display/NPU/display-recovery evidence | Pending physical | — | All rows below remain pending |

## Final integration-tree test run (2026-12-23)

Command set on main `9b9b3968` (all exit 0):

| Suite | Result |
|---|---|
| `cargo test -p drivers` | 817 passed, 0 failed, 0 ignored |
| `cargo test -p port` | 81 test targets, 1367 passed, 0 failed, 4 ignored |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` | 232 passed, 0 failed |
| `cargo test --manifest-path sys/src/lib/r9-gpui/Cargo.toml` | 91 passed, 0 failed, 1 ignored (existing V3D benchmark) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-infer/Cargo.toml` | 50 passed, 0 failed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/rio/Cargo.toml` | 400 passed, 0 failed, 1 ignored |
| `./firmware/mali/check.sh` | PASS |
| `git diff --check` | PASS |

## Clean-worktree verification (twice)

Clean detached worktrees at `9b9b3968` (`r9-wt-opi-final-v1` and
`r9-wt-opi-final-v2`) each ran the workspace `drivers` + `port` tests and the
standalone `r9-nixcfg`, `r9-gpui`, `r9-infer`, and `rio` tests:

- Pass 1 (`r9-wt-opi-final-v1`): **143 test targets, 2957 passed, 0 failed, 6 ignored**.
- Pass 2 (`r9-wt-opi-final-v2`): **143 test targets, 2957 passed, 0 failed, 6 ignored**.

`cargo xtask check` on the integration tree also passed (exit 0; checked port,
drivers, riscv64, x86_64 and kernel targets).

## Orange Pi feature-matrix build and ELF absence check

Final tree builds with `cargo xtask build --arch aarch64 --config orangepi5pro`
were run for all-off and each of `drv-mali`, `drv-vop2`, `drv-rockchip-hdmi`,
`drv-rockchip-dp`, `drv-lt8711uxd`, `drv-rknn` individually, plus the combined
`drv-vop2,drv-rockchip-hdmi` configuration. All builds exited 0.

| Build | Key ELF symbol counts |
|---|---|
| all-off | accel=0, gpu_clk=0, mali=0, vop2=0, hdmi=0, dp=0, lt=0, rknn=0, simplefb=12 |
| `drv-mali` | accel=15, gpu_clk=17, mali=24, all display/npu=0, simplefb=12 |
| `drv-vop2` alone | accel=12, vop2=0 (driver not linked without platform pair), simplefb=12 |
| `drv-rockchip-hdmi` alone | accel=12, hdmi=0 (driver not linked without platform pair), simplefb=12 |
| `drv-rockchip-dp` alone | accel=12, dp=0 (platform glue pending), simplefb=12 |
| `drv-lt8711uxd` | accel=12, lt=4 (boot power hold), simplefb=12 |
| `drv-rknn` | accel=18, rknn=33, simplefb=12 |
| `drv-vop2 + drv-rockchip-hdmi` | accel=16, vop2=11, hdmi=6, edid=1, simplefb=12 |

`v3d=2` symbols in every build are the pre-existing `port/src` devgpu/attach
V3D namespace scaffolding, not the V3D driver. All new accelerator driver
code is absent from the all-off ELF and SimpleFB is present in every build.

## Physical Orange Pi 5 Pro evidence

All rows are **pending / physical**: no physical hardware evidence has been
recorded. Host-side results cannot fill these fields.

| Area | Monitor model / EDID | Mode | Kernel config | Firmware hash | Test outcome |
|---|---|---|---|---|---|
| P0 SimpleFB fallback / all-off | Pending / physical | Pending / physical | Pending — all-off Orange Pi build | N/A (no CSF load) | Pending / physical |
| P1 Native HDMI CPU scanout | Pending / physical | Pending — 1920x1080@60 initial; 1440p/4K supported | Pending — VOP2 + HDMI QP/HDPTX enabled | N/A (do not initialize Mali in P1) | Pending / physical |
| P2 Mali CSF and native rendering | Pending / physical | Pending / physical | Pending — Mali/Panthor enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P3 Render/present and rio composition | Pending / physical | Pending / physical | Pending — Mali + VOP2 + HDMI QP/HDPTX enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P4 Secondary HDMI and recovery | Pending / physical | Pending / physical | Pending — DP TX + LT8711UXD enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P5 Compute-only NPU | Pending / physical | N/A (compute only; no display output) | Pending — RKNN/NPU feature enabled | Pending — no separate NPU firmware identified | Pending / physical |

Physical evidence must also record the exact kernel config/commit, monitor
model and EDID details, selected mode/timing, the loaded CSF firmware hash
where applicable, and the observed pass/fail outcome per acceptance gate.

## Unsafe audit

No new `unsafe` sites were added in the Orange Pi program changes (inspection
of added lines since the handoff plan: zero new `unsafe` keywords; new driver
cores are `#![forbid(unsafe_code)]`; new aarch64 platform glue uses existing
safe `Mmio`/lock/cache helpers). `UNSAFE-AUDIT.md` is left unchanged pending a
measured tree-wide remeasurement.

## Owner approvals

- 2026-12-23: P0 `port/src` namespace/NPU-isolation diff approved by owner for
  integration.
- No push has been performed or approved.

## Remaining hardware/venue-pending work

- P1: physical 1080p60/1440p/4K TMDS output, EDID/DDC, HPD/PHY lock,
  vblank/flip/no-tearing evidence; confirm CRU/PLL mux/parent defaults and
  contiguous below-DMA-limit allocation/cache sync under fragmentation.
- P2: provision the pinned CSF firmware at boot, wire GPU IRQ trap dispatch,
  complete physical Panthor/CSF bring-up, Valhall shader execution/readback,
  and a platform `MaliDisplayBackend`/presentation bridge.
- P3: bind dma-buf mappings to real Panthor BO/MMU and VOP2 addresses; wire
  platform swapchain adapter; physical sustained rio composition/no-tearing/
  no-stale-buffer/cache-readback evidence under memory pressure; AFBC deferred.
- P4: platform DP0/USBDP PHY lanes 0/1/VOP2 VP1/HPD IRQ glue and physical
  training/EDID/HPD/dual-output/unplug-replug/DPMS/suspend-resume evidence.
- P5: physical RK3588 NPU bring-up (CRU/PMU/SCMI/IOMMU registers), real model
  inference evidence, Rocket model/operator coverage validation.
- All phases: physical Orange Pi 5 Pro evidence with monitor model/EDID, mode,
  kernel config, firmware hash, and observed test outcome.
