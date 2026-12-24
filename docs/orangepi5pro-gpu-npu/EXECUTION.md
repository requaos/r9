# Orange Pi 5 Pro GPU/display/NPU execution matrix

Execution lead: main integration worktree `/Users/neilskinner/code/r9` (`main`).
No two worktrees edit the same file; the integration lead lands each worktree's
commits in dependency order.

## Worktree and file-ownership matrix

| Workstream | Phase | Worktree / branch | Owned files | Status |
|---|---|---|---|---|
| Main integration | all | `/Users/neilskinner/code/r9` (`main`) | integration merges, verification, owner stops | active |
| Registry and feature flags | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-registry` (`feat/opi-p0-registry`) | `drivers/Cargo.toml`, `drivers/src/lib.rs`, `drivers/src/registry.rs`, `drivers/src/registry_tests.rs`, `aarch64/Cargo.toml`, `nix/lib/hardware.nix`, `nix/modules/r9/hardware.nix`, `nix/modules/r9-node-options.nix`, `nix/hardware/boards/orangepi5pro.nix`, `sys/src/lib/r9-nixcfg/src/schema/hardware.rs`, `sys/src/lib/r9-nixcfg/src/emit.rs`, `sys/src/lib/r9-nixcfg/tests/hardware.rs` | integrated (linear main `64450ff5`..`6d3d451d`) |
| Firmware packaging | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-firmware` (`feat/opi-p0-firmware`) | `firmware/mali/*`, `nix/firmware/*`, `flake.nix`, `THIRD_PARTY_LICENSES.md` | integrated (`dc788f48`, `9959b534`) |
| FDT accelerator inventory | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-fdt` (`feat/opi-p0-fdt`) | `drivers/src/soc/rk3588_accel.rs`, `drivers/src/soc/rk3588_accel_tests.rs`, `drivers/src/soc/mod.rs`, `aarch64/src/platform/orangepi5pro/board.rs` | integrated (`77d86d57`..`edf201d9`) |
| Namespace and NPU isolation | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-namespace` (`feat/opi-p0-namespace`) | `port/src/devgpu.rs`, `port/src/dat.rs`, `port/src/namec.rs`, `port/src/pgrp.rs`, new `port/src/devnpu.rs`, related port tests | integrated (`6cfc6d5a`, `d90fbacb`) after owner approval 2026-12-23 |
| Documentation and audit | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-docs` (`feat/opi-p0-docs`) | `docs/orangepi5pro-gpu-npu/*`, `HowItWorks.md`, `UNSAFE-AUDIT.md` | integrated (`d87ba1a5`, `30912ebe`) |
| P1 native HDMI/VOP2 scanout | P1 | `/Users/neilskinner/code/r9-wt-opi-p1-hdmi` + `feat/opi-p1-bringup` | new `drivers/src/display/{edid,vop2,rockchip_hdmi}.rs` + tests, `drivers/src/soc/rk3588_display_clk.rs`, Orange Pi `hdmi.rs`/platform glue, scanout DMA/cache sync | integrated host cores + bring-up (`45d3a318`..`4e6c968d`, `05b347db`..`55151a66`); physical gate pending |
| P2 Mali CSF/rendering | P2 | `feat/opi-p2-mali`, `feat/opi-p2-gpui`, `feat/opi-p2-platform` | `drivers/src/gpu/mali*`, `drivers/src/soc/rk3588_gpu_clk.rs`, `aarch64/.../mali.rs`, `sys/src/lib/r9-gpui/src/mali/*` | integrated (`b4945e41`..`e55eb09c`, `bca4d822`, `c8937dde`, `043475f9`..`acea3d27`); physical gate pending |
| P3 dma-buf/swapchain/rio composition | P3 | `feat/opi-p3-drivers`, `feat/opi-p3-rio` | `drivers/src/display/{dmabuf,present}.rs` + tests, `r9-gpui/src/composition.rs`, Mali multi-target/damage/recovery, rio desktop integration | integrated (`efac216e`..`9b7b5b2c`, `76108b9f`..`ffebab8e`); physical gate pending |
| P4 secondary DP/LT8711UXD | P4 | `feat/opi-p4-core` + integration power hold | `drivers/src/display/{dp,lt8711uxd}.rs` + tests, Orange Pi boot power hold `lt8711uxd.rs` | integrated (`91bd12e0`..`f7e54625`, `1e68d5bb`); physical/platform gate pending |
| P5 Rocket NPU driver | P5 | `/Users/neilskinner/code/r9-wt-opi-p5-npu` (`feat/opi-p5-npu`) | new `drivers/src/npu/*`, `drivers/src/lib.rs`, Orange Pi platform glue (`board.rs`, `drivers.rs`, `trap.rs`, new `npu.rs`) | integrated (`416b366b`..`ff16a301`) |
| P5 RknnBackend / r9-infer | P5 | `/Users/neilskinner/code/r9-wt-opi-p5-infer` (`feat/opi-p5-infer`) | `sys/src/libstd_r9/examples/r9-infer/src/*`, new NPU transport/tests | integrated (`862157c3`, `d1fcb28a`) |

## Owner approval log

| Date | Stop | Decision |
|---|---|---|
| 2026-12-23 | P0 `port/src` namespace and NPU isolation diff (`feat/opi-p0-namespace`, commits `5012bac1`/`92797297`) | Approved by owner for integration (linear main `d90fbacb`) |

## Locked feature flag names (P0)

All flags are disabled by default and are not added to any board or
`all-drivers` bundle until their phase gate passes.

| Component | Cargo feature | Nix driver key |
|---|---|---|
| Mali-G610 / Panthor CSF | `drv-mali` | `hardware.drivers.gpu.mali.enable` |
| VOP2 | `drv-vop2` | `hardware.drivers.display.vop2.enable` |
| Native HDMI QP/HDPTX | `drv-rockchip-hdmi` | `hardware.drivers.display.rockchipHdmi.enable` |
| Secondary DP TX | `drv-rockchip-dp` | `hardware.drivers.display.rockchipDp.enable` |
| LT8711UXD bridge | `drv-lt8711uxd` | `hardware.drivers.display.lt8711uxd.enable` |
| RKNN compute-only NPU | `drv-rknn` | `hardware.drivers.npu.rknn.enable` |

## Shared-file integration owners

| File | Integration owner |
|---|---|
| `port/src/devgpu.rs` | Integration lead; P0 namespace owner only, later P2/P5 changes re-review |
| `aarch64/src/platform/orangepi5pro/board.rs` | Integration lead; P0 FDT inventory owner only, later P1/P2/P4/P5 changes sequential |
| `aarch64/src/platform/orangepi5pro/drivers.rs` | Integration lead; P1+ owners serialize through integration lead |
| `nix/lib/hardware.nix`, `nix/modules/r9/hardware.nix` | P0 registry owner; later changes through integration lead |
| `sys/src/libstd_r9/examples/r9-infer/src/*` | P5 owner; no other workstream edits |

## P0 workstream contracts

- Registry: add a capability-tagged accelerator registry (`AcceleratorKind`,
  capability bits, descriptors) and the six independent default-off flags;
  update the Nix hardware schema and its `r9-nixcfg` host mirror; prove each
  flag builds alone and all-off builds keep SimpleFB.
- Firmware: package `arm/mali/arch10.8/mali_csffw.bin` with a pinned SHA-256
  from linux-firmware, include the Arm EULA (`LICENCE.mali_csffw`), expose a
  Nix derivation and record the source/license; no `libmali` or `librknnrt`.
- FDT inventory: parse Mali, VOP2, HDMI QP, DP, LT8711UXD (if described) and
  the three RKNN core nodes, resolving clocks, resets, power domains, IOMMUs
  and IRQs from phandles without any MMIO access or hardware enablement;
  wire it into Orange Pi boot logging under the accelerator features only.
- Namespace/isolation: expose `#G/mali` and `#G/npu` scaffolding with
  owner-checked per-context state seams; NPU exposes compute-only nodes and
  explicitly rejects constructed drawing/render/present/scanout/blit/
  `bind-gpu`/mode/edid/damage requests; no presenter or devdraw hook.
  Owner approval required before landing any `port/src` change.
- Documentation/audit: update phase status, `HowItWorks.md` behavior, unsafe
  audit if new unsafe sites land, and preserve the phase verification log.
