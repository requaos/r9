# Orange Pi 5 Pro GPU/display/NPU execution matrix

Execution lead: main integration worktree `/Users/neilskinner/code/r9` (`main`).
No two worktrees edit the same file; the integration lead lands each worktree's
commits in dependency order.

## Worktree and file-ownership matrix

| Workstream | Phase | Worktree / branch | Owned files | Status |
|---|---|---|---|---|
| Main integration | all | `/Users/neilskinner/code/r9` (`main`) | integration merges, verification, owner stops | active |
| Registry and feature flags | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-registry` (`feat/opi-p0-registry`) | `drivers/Cargo.toml`, `drivers/src/lib.rs`, `drivers/src/registry.rs`, `drivers/src/registry_tests.rs`, `aarch64/Cargo.toml`, `nix/lib/hardware.nix`, `nix/modules/r9/hardware.nix`, `nix/modules/r9-node-options.nix`, `nix/hardware/boards/orangepi5pro.nix`, `sys/src/lib/r9-nixcfg/src/schema/hardware.rs`, `sys/src/lib/r9-nixcfg/src/emit.rs`, `sys/src/lib/r9-nixcfg/tests/hardware.rs` | integrated (`bbc4f9cf`) |
| Firmware packaging | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-firmware` (`feat/opi-p0-firmware`) | `firmware/mali/*`, `nix/firmware/*`, `flake.nix`, `THIRD_PARTY_LICENSES.md` | integrated (`cfd43c96`) |
| FDT accelerator inventory | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-fdt` (`feat/opi-p0-fdt`) | `drivers/src/soc/rk3588_accel.rs`, `drivers/src/soc/rk3588_accel_tests.rs`, `drivers/src/soc/mod.rs`, `aarch64/src/platform/orangepi5pro/board.rs` | integrated (`b8460b28`) |
| Namespace and NPU isolation | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-namespace` (`feat/opi-p0-namespace`) | `port/src/devgpu.rs`, `port/src/dat.rs`, `port/src/namec.rs`, `port/src/pgrp.rs`, new `port/src/devnpu.rs`, related port tests | integrated (`9946e630`) after owner approval 2026-12-23 |
| Documentation and audit | P0 | `/Users/neilskinner/code/r9-wt-opi-p0-docs` (`feat/opi-p0-docs`) | `docs/orangepi5pro-gpu-npu/*` (except this matrix's integration row), `HowItWorks.md`, `UNSAFE-AUDIT.md` | integrated (`74ec8e59`) |
| P1 native HDMI/VOP2 scanout | P1 | `/Users/neilskinner/code/r9-wt-opi-p1-hdmi` (`feat/opi-p1-hdmi`) | new `drivers/src/display/{edid,vop2,rockchip_hdmi}.rs` + tests, `drivers/src/display/mod.rs`, `drivers/src/lib.rs`, Orange Pi platform glue (`board.rs`, `drivers.rs`, `trap.rs`, new `hdmi.rs`) | dispatched |
| P5 Rocket NPU driver | P5 | `/Users/neilskinner/code/r9-wt-opi-p5-npu` (`feat/opi-p5-npu`) | new `drivers/src/npu/*`, `drivers/src/lib.rs`, Orange Pi platform glue (`board.rs`, `drivers.rs`, `trap.rs`, new `npu.rs`) | dispatched |
| P5 RknnBackend / r9-infer | P5 | `/Users/neilskinner/code/r9-wt-opi-p5-infer` (`feat/opi-p5-infer`) | `sys/src/libstd_r9/examples/r9-infer/src/*`, new NPU transport/tests | dispatched |

## Owner approval log

| Date | Stop | Decision |
|---|---|---|
| 2026-12-23 | P0 `port/src` namespace and NPU isolation diff (`feat/opi-p0-namespace`, commits `5012bac1`/`92797297`) | Approved by owner for integration; merged at `9946e630` |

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
