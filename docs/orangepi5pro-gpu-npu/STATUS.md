# Orange Pi 5 Pro GPU/display/NPU P0 status

**Date:** 2026-12-23
**Program:** [README.md](README.md) · **Execution matrix:** [EXECUTION.md](EXECUTION.md)
**Verification log:** [VERIFICATION.md](VERIFICATION.md)

**Current phase:** P0 (scaffolding and firmware) — workstreams dispatched,
integration and acceptance pending. P1–P5 are not complete.

## Non-negotiable P0 defaults

- All six accelerator drivers/features are independent and disabled by default
  until their gates pass:
  - `drv-mali` / `hardware.drivers.gpu.mali.enable`
  - `drv-vop2` / `hardware.drivers.display.vop2.enable`
  - `drv-rockchip-hdmi` / `hardware.drivers.display.rockchipHdmi.enable`
  - `drv-rockchip-dp` / `hardware.drivers.display.rockchipDp.enable`
  - `drv-lt8711uxd` / `hardware.drivers.display.lt8711uxd.enable`
  - `drv-rknn` / `hardware.drivers.npu.rknn.enable`
- SimpleFB remains the default fallback. P0 does not enable or initialize any
  accelerator.
- No hardware success or P1–P5 completion is claimed. Physical Orange Pi 5 Pro
  evidence is pending.

## P0 workstream status

| Workstream | Owner worktree / branch | P0 contract | Status |
|---|---|---|---|
| Registry and feature flags | `/Users/neilskinner/code/r9-wt-opi-p0-registry` (`feat/opi-p0-registry`) | Capability-tagged accelerator registry (`AcceleratorKind`, capability bits, descriptors) and six independent default-off flags; Nix and `r9-nixcfg` schema parity; all-off build keeps SimpleFB | Dispatched; integration pending |
| Firmware packaging | `/Users/neilskinner/code/r9-wt-opi-p0-firmware` (`feat/opi-p0-firmware`) | Package `arm/mali/arch10.8/mali_csffw.bin` with pinned SHA-256 and Arm EULA; no `libmali` or `librknnrt` | Dispatched; integration pending |
| FDT accelerator inventory | `/Users/neilskinner/code/r9-wt-opi-p0-fdt` (`feat/opi-p0-fdt`) | Read-only parse of Mali, VOP2, HDMI QP, DP, LT8711UXD (if described), and three RKNN core nodes; resolve clocks, resets, power domains, IOMMUs, and IRQs from phandles; no MMIO or hardware enablement | Dispatched; integration pending |
| Namespace and NPU isolation | `/Users/neilskinner/code/r9-wt-opi-p0-namespace` (`feat/opi-p0-namespace`) | `#G/mali` and `#G/npu` scaffolding with owner-checked per-context state; compute-only NPU rejection tests; no presenter/devdraw hook | Dispatched; owner stop pending (`port/src` diff approval) |
| Documentation and audit | `/Users/neilskinner/code/r9-wt-opi-p0-docs` (`feat/opi-p0-docs`) | P0 status/verification records, README notes, `HowItWorks.md` behavior, unsafe audit if sites land | Documentation committed on workstream branch; integration pending |

Integration order and shared-file ownership are recorded in
[EXECUTION.md](EXECUTION.md). No commit IDs from unintegrated workstreams are
assumed here; the integration lead records them when landing.

## Decisions locked by the plan

- Paths stay separate: Mali rendering -> VOP2 presentation -> HDMI/DP output;
  RKNN compute -> model/tensor execution only.
- P0 keeps all six flags default-off and preserves SimpleFB as the default
  fallback until every accelerated gate passes.
- The accelerator registry is capability-tagged (`AcceleratorKind`, capability
  bits, descriptors); don't add another hard-coded native backend beside V3D.
- Firmware packaging pins `arm/mali/arch10.8/mali_csffw.bin` SHA-256 and
  includes the Arm EULA (`LICENCE.mali_csffw`). No proprietary `libmali` or
  `librknnrt` without an explicit owner/license decision.
- FDT inventory is read-only: parse nodes and resolve clocks, resets, power
  domains, IOMMUs, and IRQs from phandles without MMIO access or hardware
  enablement; boot logging is compiled under the accelerator features only.
- NPU is compute-only: no drawing, rendering, presentation, scanout, blit,
  `bind-gpu`, `mode`, `edid`, or `damage` API; no presenter or `devdraw` hook
  (`ScenePresenter`/rio/`HostBlit`); no Venus capsets or VirtIO packet
  emulation; no display endpoints in its FDT description; no Venus migration
  format. Each cloned context owns its models, tensors, mappings, jobs, replies,
  fences, owner metadata, and open references; cross-context access is denied
  and last close cancels or drains work before release.
- Do not reuse V3D BCL/RCL/QPU or VirtIO/Venus packets as a Mali command stream.
- Do not require HDMI 2.1 FRL or 8K60; current native HDMI is TMDS. Start with
  linear XRGB8888 and a software cursor; AFBC waits until linear
  render/present is stable and producer/plane modifiers match.
- Prefer Rocket for the initial NPU implementation unless the owner decides
  otherwise after license review.
- Host mocks never establish hardware completion; physical Orange Pi 5 Pro
  evidence is required for final completion.
- Atomic commits carry no AI attribution; pushes require explicit owner
  approval.

## Owner stops

| Stop | Trigger | Required action | Status |
|---|---|---|---|
| P0 namespace landing | `port/src` scaffolding diff (`devgpu.rs`, `dat.rs`, `namec.rs`, `pgrp.rs`, `devnpu.rs` and tests) | Review and approve the `port/src` diff before integration | Pending |
| P0 integration acceptance | All P0 workstreams ready to land | Approve integration order, owner-stop evidence, and push if requested | Pending |
| Proprietary runtime choice | Any use or redistribution of `libmali` or `librknnrt` | Explicit owner/license decision; otherwise omit | Not requested |
| NPU stack change | Rocket operator/model coverage insufficient for P5 | Stop and request owner decision before choosing proprietary RKNN runtime | Not triggered |
| Later `port/src` changes | P2/P5 changes to `devgpu.rs` or NPU dispatcher | Re-review and owner approval before integration | Future |

No owner approvals for P0 have been recorded yet.

## Evidence placeholders

- Host verification status and commands: [VERIFICATION.md](VERIFICATION.md).
- Physical Orange Pi 5 Pro evidence (monitor model/EDID, mode, kernel config,
  firmware hash, test outcome): **pending / physical** — no hardware run has
  been recorded.
- Unsafe audit: P0 is expected to add no unsafe sites in `drivers/` or `port/`.
  `UNSAFE-AUDIT.md` is left unchanged in this documentation workstream and must
  only be updated from a measured tree once P0 code lands.
- Remaining venue-only or hardware-pending work: P0 host tests and builds are
  still to be run by their owning workstreams/integration lead; all P1–P5
  hardware gates remain pending.
