# Orange Pi 5 Pro GPU/display/NPU status

**Date:** 2026-12-23
**Program:** [README.md](README.md) · **Execution matrix:** [EXECUTION.md](EXECUTION.md)
**Verification log:** [VERIFICATION.md](VERIFICATION.md)

## Summary

P0 is integrated and verified on host/compile/ELF evidence. P1–P5 portable
driver cores, host tests, GPUI/rio composition, and the P5 compute-only NPU
backend are integrated on linear `main`. All six accelerator features remain
**default-off**; SimpleFB remains the default fallback. Physical Orange Pi 5
Pro evidence is **pending** for every phase: host mocks and compile checks do
not establish hardware completion, and no phase hardware gate is claimed
complete.

## Feature flags (all default-off)

- `drv-mali` / `hardware.drivers.gpu.mali.enable`
- `drv-vop2` / `hardware.drivers.display.vop2.enable`
- `drv-rockchip-hdmi` / `hardware.drivers.display.rockchipHdmi.enable`
- `drv-rockchip-dp` / `hardware.drivers.display.rockchipDp.enable`
- `drv-lt8711uxd` / `hardware.drivers.display.lt8711uxd.enable`
- `drv-rknn` / `hardware.drivers.npu.rknn.enable`

No new flag joins a board or `all-drivers` bundle until its phase gate passes.
An all-off Orange Pi build keeps SimpleFB and omits the accelerator drivers.

## Phase status

| Phase | Host-side status | Hardware-pending work |
|---|---|---|
| **P0** Scaffolding/firmware | Complete on main: capability-tagged accelerator registry; pinned `mali_csffw.bin` + Arm EULA (no `libmali`/`librknnrt`); read-only FDT inventory; `#G/mali` and compute-only `#G/npu` scaffolding with negative isolation tests; Nix/`r9-nixcfg` schema parity | Physical all-off SimpleFB boot evidence |
| **P1** Native HDMI CPU scanout | EDID/CTA-861 parser and mode selection (1080p60 initial; 1440p/4K entries, TMDS only); RK3588 VOP2 VP0 timings/linear XRGB8888/double-buffered atomic flips/vblank sequence/software cursor; Rockchip HDMI QP/DDC/HPD debounce/HDPTX TMDS PHY core; RK3588 CRU/PMU/reset/clock helper; multi-page below-DMA-limit scanout allocator with cache sync; fail-closed Orange Pi probe | Physical monitor EDID/mode, DDC/HPD/PHY lock, vblank/flip/no-tearing evidence; verify CRU/PLL/mux defaults and allocator behavior on silicon |
| **P2** Mali CSF/native rendering | Firmware validation against pinned SHA-256/format; Valhall GPU MMU/address spaces/lifetime BOs; CSF CSG/CSI queues/ring submission/doorbells/timeline sync/reset/context recreation; `MaliBackend` impl; Valhall descriptor/CSF stream encoder; GPUI `MaliPresenter` + `MaliWindowFactory` + namespace transport; Orange Pi GPU PD/clock/reset helper + platform glue with fail-closed firmware provisioning hook | Provision real CSF firmware at boot, physical Panthor/CSF boot, GPU IRQ trap wiring, real shader ISA/pixel output, `MaliDisplayBackend`/presentation wiring, physical render evidence |
| **P3** Render/present and rio composition | dma-buf-style ownership with linear-XRGB8888-only enforcement, per-device mappings, out/release fences, cache sync hooks; double/triple-buffer present queue with GPU-completion gating, damage coalescing, software cursor, CPU recovery; rio layered composition (occlusion, sweep, resize, damage coalescing, cursor, fallback) and Mali multi-target/recovery path | Bind dma-buf mappings to real Panthor BO/MMU and VOP2 addresses; physical sustained rio composition/no-tearing/no-stale-buffer/CPU-readback under memory pressure; AFBC deferred until modifier parity is proven |
| **P4** Secondary HDMI/recovery | Two-lane RK3588 DP TX core: native AUX/I2C-over-AUX DDC, DPCD caps, TPS training with link-rate fallback, scrambling/enhanced framing, video timing/DPMS/suspend/resume, HPD debounce/re-probe, safe-mode recovery, dual-output coordinator; LT8711UXD autonomous bridge core (power hold, HPD/EDID/re-probe, DPMS/suspend/resume, no FRL/8K); Orange Pi boot power hold on GPIO3_PC2 from boot | Platform DP0/USBDP PHY lanes 0/1/VOP2 VP1/HPD IRQ glue, physical DP training/EDID/HPD/dual-output/unplug-replug/DPMS/suspend-resume evidence |
| **P5** Compute-only NPU | Portable Rocket RK3588 NPU core (three rknn-core nodes + vendor fallback, power/clock/reset traits, bounded queues, model/tensor/IOMMU ownership, completion/timeout/reset/drain, `NpuBackend` impl); Orange Pi `drv-rknn` glue publishing `#G/npu`; `RknnBackend` behind `ComputeBackend` with persistent tensor/model residency, stage-level submission and NEON/scalar fallback; negative tests prove no display/presenter API | Boot/run on physical RK3588 NPU, real CRU/PMU/SCMCI/IOMMU register programming, physical model/inference evidence, Rocket operator/model coverage validation (no proprietary RKNN selected) |

## Locked invariants preserved

- Paths stay separate: Mali rendering -> VOP2 presentation -> HDMI/DP output;
  RKNN compute -> model/tensor execution only.
- NPU is compute-only: no drawing/render/present/scanout/blit/`bind-gpu`/
  `mode`/`edid`/`damage` API, no presenter/`devdraw`/`HostBlit` hook, no Venus
  capsets/VirtIO emulation, no migration format, no display FDT endpoints.
- No Venus capset/VirtIO packet emulation for Mali; no V3D BCL/RCL/QPU reuse
  as a Mali command stream.
- No proprietary `libmali` or `librknnrt` added. Panthor CSF firmware is pinned
  by SHA-256 with its Arm EULA.
- Start linear XRGB8888; AFBC deferred. Software cursor initially (VOP2 has
  no legacy DRM cursor plane).
- No HDMI 2.1 FRL/8K requirement or claim.
- SimpleFB remains the default fallback; every failure path leaves it intact.
- Atomic commits carry no AI attribution; no push performed.

## Owner approvals

| Date | Stop | Decision |
|---|---|---|
| 2026-12-23 | P0 `port/src` namespace and NPU isolation diff | Approved by owner for integration |
| Push | any remote push | Not requested / not performed |

No proprietary runtime choice was requested; Rocket was used unless owner
chooses otherwise after a license review.

## Evidence and remaining work

- Host verification commands/results: [VERIFICATION.md](VERIFICATION.md).
- Physical Orange Pi 5 Pro evidence (monitor model/EDID, mode, kernel config,
  firmware hash, test outcome): **pending / physical** for all phases.
- Unsafe audit: no new `unsafe` sites were added by the Orange Pi program
  work; `UNSAFE-AUDIT.md` is left unchanged until a measured tree-wide
  remeasurement.
- Hardware/platform follow-ups still open: P1 silicon validation (CRU/PLL
  parent/mux and allocator fragmentation/cache sync); P2 boot firmware
  provisioning + GPU IRQ trap hook + Mali display backend/present wiring; P3
  platform swapchain/dmabuf adapter wiring; P4 platform DP0/USBDP/VP1 glue;
  P5 physical NPU bring-up and Rocket model coverage.
