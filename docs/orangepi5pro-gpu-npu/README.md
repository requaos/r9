# Orange Pi 5 Pro GPU, Display, and Compute-Only NPU Plan

**Status:** Implementation handoff baseline; P0 scaffolding dispatched, not yet integrated
**Date:** 2026-12-23
**Target:** Orange Pi 5 Pro 16 GB, Rockchip RK3588S
**Execution prompt:** [HANDOFF.md](HANDOFF.md)
**P0 records:** [STATUS.md](STATUS.md) · [VERIFICATION.md](VERIFICATION.md)

**P0 defaults:** all six accelerator drivers/features (`drv-mali`, `drv-vop2`,
`drv-rockchip-hdmi`, `drv-rockchip-dp`, `drv-lt8711uxd`, `drv-rknn`) are
independent and disabled by default. SimpleFB remains the default fallback.
No hardware success or P1–P5 completion is claimed; physical Orange Pi 5 Pro
evidence is pending.

## 1. Objective and scope

Implement a complete accelerated display path for the Orange Pi 5 Pro and expose both accelerators through `#G` with explicit capabilities:

- Mali-G610 MP4 for graphics and optional GPU compute.
- VOP2 and the native/secondary display outputs for presentation.
- RKNN NPU for model/tensor execution only, with no drawing, rendering, scanout, or presentation API.

The final architecture must keep these paths separate:

```text
Mali rendering -> VOP2 presentation -> HDMI/DP output
RKNN compute   -> model/tensor execution only
```

Current r9 has only a firmware-provided SimpleFB software framebuffer on this board. This plan adds real drivers; it does not rename SimpleFB as GPU acceleration.

### Non-goals for the initial implementation

- HDMI 2.1 FRL or an 8K60 acceptance requirement.
- Proprietary `libmali` or `librknnrt` redistribution without a separate license review.
- Reusing V3D BCL/RCL/QPU or VirtIO/Venus packets as a Mali command stream.
- Treating Rocket/Mesa Teflon as a drop-in RKNN API or `.rknn` model replacement.
- A legacy hardware cursor plane, which VOP2 does not expose.
- AFBC before linear XRGB8888 render/present is stable.
- NPU drawing, rendering, presentation, scanout, or rio integration.

## 2. Verified hardware and driver facts

### 2.1 Mali-G610 MP4

The board has a four-core Arm Mali-G610, also called MC4. It is a third-generation Valhall GPU, identified by Mesa as Valhall v10 with GPU ID `0xa867`.

Mali renders into memory but has no display controller. The appropriate mainline kernel driver is **Panthor**, not the older `panfrost` kernel driver. The current open-source stack is:

- Panthor for device initialization, GPU MMU, buffer objects, scheduling, command submission, and synchronization.
- Mesa Panfrost for OpenGL/OpenGL ES.
- PanVK for Vulkan.
- Rusticl for OpenCL.

Current Mesa lists G610 support for OpenGL ES 3.1, OpenGL 3.1, Vulkan 1.4, and OpenCL 3.0. These are current-stack capabilities, not a guarantee for every distribution.

The vendor alternative is `mali_kbase` plus proprietary `libmali`. Kernel DDK, firmware, and `libmali` versions must be matched and must not be mixed arbitrarily with Panthor.

### 2.2 RKNN NPU

The NPU has three cores providing **6 TOPS total**, not 6 TOPS per core. Rockchip lists INT4/INT8/INT16/FP16/BF16/TF32 support for the RK3588 family; Orange Pi specifically advertises INT4/INT8/INT16 mixed operation.

Two incompatible software stacks exist:

| Stack | Benefit | Limit |
|---|---|---|
| Mainline `accel/rocket` + Mesa Rocket/Teflon | Open kernel and Mesa path; no proprietary Rockchip runtime | Not an RKNN API replacement, does not directly consume `.rknn` models, and has narrower operator/model coverage |
| Rockchip RKNPU2 + `librknnrt.so` | Production RKNN workflow and broader compatibility | Proprietary runtime, version coupling, and restrictive licensing |

They must not both own the hardware. Vendor DTS uses one `rockchip,rk3588-rknpu` node; mainline Rocket uses three `rockchip,rk3588-rknn-core` nodes.

### 2.3 Display pipeline

```text
Native HDMI:
Mali or CPU -> DRAM buffer -> VOP2 VP0
           -> Synopsys DW HDMI QP -> Samsung HDPTX PHY -> HDMI

Secondary HDMI:
Mali or CPU -> DRAM buffer -> VOP2 VP1
           -> DP TX -> USBDP combo PHY, two lanes
           -> Lontium LT8711UXD -> HDMI
```

Current upstream native HDMI is TMDS-based because FRL is not yet supported. Initial acceptance therefore targets 1080p60 and supported 1440p/4K modes, not 8K60.

VOP2 provides primary and overlay planes but no legacy DRM cursor plane. Use a software cursor initially or dedicate an overlay plane later.

The LT8711UXD is configured autonomously through resistor straps. R9, R17, and R27 are unpopulated on this board, leaving it invisible on I2C. Its power must be held enabled from boot so HPD can assert, EDID can be read, and modeset can begin.

## 3. Firmware and licensing

| Component | Requirement and source | Notes |
|---|---|---|
| Mali CSF firmware | `arm/mali/arch10.8/mali_csffw.bin` from [linux-firmware](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/tree/arm/mali/arch10.8/mali_csffw.bin), [Armbian](https://github.com/armbian/firmware/blob/master/arm/mali/arch10.8/mali_csffw.bin), Debian `firmware-misc-nonfree`, or [Firefly](https://gitlab.com/firefly-linux/external/libmali/-/raw/firefly/firmware/g610/mali_csffw.bin) | Required by Panthor. Proprietary Arm `LICENCE.mali_csffw`; pin a hash and include the EULA. |
| Vendor `libmali` | [JeffyCN AArch64 libraries](https://github.com/JeffyCN/mirrors/tree/libmali/lib/aarch64-linux-gnu) | Optional alternative userspace, not firmware. Separate EULA and DDK-version requirements. |
| Rockchip `librknnrt.so` | [`rknpu2/runtime/Linux/librknn_api/aarch64/librknnrt.so`](https://github.com/airockchip/rknn-toolkit2/blob/master/rknpu2/runtime/Linux/librknn_api/aarch64/librknnrt.so) | Proprietary userspace runtime, not NPU microcode. Do not use `librknnmrt.so`. Review the RKNN SDK License before redistribution. |
| `rknn_server` | [`rknpu2/runtime/Linux/rknn_server/aarch64/usr/bin/rknn_server`](https://github.com/airockchip/rknn-toolkit2/blob/master/rknpu2/runtime/Linux/rknn_server/aarch64/usr/bin/rknn_server) | Optional PC-debugging proxy, not firmware and not needed for local inference. |
| VOP2/HDMI/DP/LT8711UXD | No display firmware blob identified | Board power, clocks, resets, PHY setup, EDID, and link training are still required. |
| TF-A/SCMI/U-Boot/DDR firmware | Platform boot supply | Separate from GPU/NPU/display firmware. |

No separate NPU microcode requirement was found in either documented NPU stack. Rockchip’s vendor `mali_kbase` can embed Mali CSF firmware with `CONFIG_MALI_CSF_INCLUDE_FW=y`; that configuration does not need a separate rootfs Mali firmware file.

## 4. Current r9 state and reusable seams

### Existing

- Orange Pi SimpleFB initialization and `#i` scanout: `aarch64/src/platform/orangepi5pro/board.rs:1924-1981`.
- Native Raspberry Pi V3D backend with BOs, submission, fences, reset, and statistics: `drivers/src/gpu/` and `aarch64/src/platform/raspi4b/v3d.rs`.
- Venus per-open contexts, owner checks, blobs, fences, and migration state: `port/src/devgpu.rs`.
- `devdraw` `Framebuffer2D` scanout hook: `port/src/devdraw.rs:3835-3851`.
- GPUI `ScenePresenter`: `sys/src/lib/r9-gpui/src/presenter.rs`.
- `ComputeBackend` in `r9-infer`, currently NEON on aarch64: `sys/src/libstd_r9/examples/r9-infer/src/backend.rs`.
- Bounds-checked MMIO, cache maintenance, and DMA helpers: `aarch64/src/platform/orangepi5pro/drivers.rs`.

### Missing

- Mali initialization, GPU MMU, command streams, and Valhall shader support.
- VOP2, HDMI QP/PHY, DP, and LT8711UXD drivers.
- Any native `#G` publication on Orange Pi.
- Any NPU device, backend, model/tensor interface, or `r9-infer` integration.
- A general BO/tensor allocator. Existing `ContigDma` is limited to one 2 MiB block and `OpiDma::alloc_page` to 4 KiB.

V3D’s global state is not a suitable multi-client model. Use Venus-style per-context ownership for Mali and NPU.

## 5. Locked device boundary

A logical namespace such as the following is acceptable; exact QID values remain an implementation detail:

```text
#G/
├── mali/
│   ├── clone
│   ├── <ctx>/{ctl,cmd,blob,fence,stats}
│   └── display/{mode,edid,present,damage}
└── npu/
    ├── clone
    └── <ctx>/{ctl,info,model,tensor,submit,fence,stats}
```

Mali capabilities:

```text
RENDER | COMPUTE | DMA | FENCE | TEXTURE | DISPLAY | PRESENT
```

NPU capabilities:

```text
COMPUTE | DMA | MODEL | TENSOR | FENCE
```

The NPU MUST NOT have:

- `draw`, `render`, `present`, `scanout`, `blit`, `bind-gpu`, `mode`, `edid`, or `damage` nodes.
- `ScenePresenter` or rio presenter registration.
- `devdraw` publication or a `HostBlit` hook.
- Venus capsets or VirtIO packet emulation.
- Display endpoints in its FDT description.
- The Venus migration format.

Each cloned NPU context owns its models, tensors, mappings, jobs, replies, fences, owner metadata, and open references. Last close cancels or drains jobs before releasing device-owned resources. Cross-context tensor access is denied.

Add negative tests that manually construct drawing/render/present requests and prove they fail, rather than merely checking that those names are absent from a directory listing.

## 6. Implementation phases

### P0 — Firmware, capability registry, and integration scaffolding

1. Add a capability-tagged accelerator registry rather than hard-coding another native backend beside V3D.
2. Add independent feature flags for Mali, VOP2, native HDMI, secondary DP/LT8711UXD, and RKNN. Keep all new flags disabled by default until their gates pass.
3. Package `mali_csffw.bin` with a pinned hash and Arm EULA. Do not add `libmali` or `librknnrt` without a separate owner/license decision.
4. Add the `#G/mali` and `#G/npu` namespace/capability scaffolding and negative NPU isolation tests.
5. Map FDT nodes, clocks, resets, power domains, IOMMUs, and IRQs without enabling the hardware.
6. Preserve SimpleFB as the default fallback.

Primary touchpoints:

- `drivers/src/{gpu,display,lib.rs,registry.rs}`
- `drivers/Cargo.toml`, `aarch64/Cargo.toml`
- `nix/lib/hardware.nix`, `nix/modules/r9/hardware.nix`, `nix/hardware/boards/orangepi5pro.nix`
- `port/src/{devgpu.rs,dat.rs,namec.rs,pgrp.rs}`
- `aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs}`

Gate: `#G/npu` has no drawing/render/present API, SimpleFB still boots, and each feature can be enabled independently.

### P1 — Native HDMI VOP2 CPU scanout

1. Parse EDID and choose 1920x1080@60 initially.
2. Program VOP2 clocks, resets, video-port timing, and a linear XRGB8888 primary plane.
3. Implement native HDMI QP/HDPTX setup, DDC, HPD debounce, and link validation.
4. Use a software cursor.
5. Implement vblank interrupts and atomic page flips with double buffering.
6. Fall back to SimpleFB on VOP2/HDMI failure.

Primary touchpoints:

- New `drivers/src/display/{vop2.rs,rockchip_hdmi.rs}` and tests
- `drivers/src/display/vc4_display.rs` only for generic EDID/mode/InfoFrame concepts
- `port/src/devdraw.rs`
- `aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs}`, `aarch64/src/trap.rs`

Gate: repeated 1080p60 atomic flips with correct vblank sequence/timestamps, no tearing, no reuse-before-release, and a working SimpleFB fallback. No Mali initialization is required for this gate.

### P2 — Mali CSF initialization and native rendering

1. Load and validate `mali_csffw.bin`, then initialize GPU power, clocks, resets, and firmware.
2. Implement GPU MMU address spaces and lifetime-managed buffer objects.
3. Implement command-stream groups, queues, ring submission, doorbells, and timeline synchronization.
4. Give each open context owner-checked BO/job/fence state.
5. Add Valhall shader/pipeline support and a GPUI `MaliPresenter` behind `ScenePresenter`.
6. Add GPU fault, timeout, reset, and context-recreation behavior.

Primary touchpoints:

- New `drivers/src/gpu/{mali.rs,mali_mmu.rs,mali_csf.rs,mali_shader.rs}` and tests
- `port/src/devgpu.rs`
- `sys/src/lib/r9-gpui/src/{presenter.rs,mali/}`
- `aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs}`, `aarch64/src/trap.rs`

Gate: textured scenes are rendered by Mali, including atlas text, clipping, and blending. V3D and Venus remain unchanged. CSF absence or mismatch fails cleanly and preserves SimpleFB.

### P3 — Render/present integration and full rio composition

1. Share buffers through dma-buf-style ownership and per-device mappings, not raw GPU virtual addresses.
2. Start with linear XRGB8888. Add AFBC only when producer and selected VOP2 plane support the exact modifier.
3. Pass GPU completion into atomic page flips and honor release/out fences before reusing scanout buffers.
4. Use double or triple buffering and explicit CPU/device cache synchronization.
5. Implement full rio scenes: occlusion, sweep, resize, damage coalescing, and software/overlay cursor behavior.
6. Retain a CPU-rendered recovery path for GPU reset or initialization failure.

Gate: full rio scenes with occlusion, sweep, resize, and damage updates show no tearing or stale buffers under sustained composition. CPU readback patterns expose cache/mapping errors under memory pressure.

### P4 — Secondary HDMI and recovery hardening

1. Hold LT8711UXD power enabled from boot.
2. Configure two DP lanes and implement AUX/DPCD link training.
3. Implement EDID, HPD, and re-probe behavior.
4. Validate dual-output operation and independent modes.
5. Add hotplug, DPMS, suspend/resume, PHY-lock timeout, and safe-mode recovery.
6. Test GPU reset independently of display recovery.

Primary touchpoints:

- New `drivers/src/display/{dp.rs,lt8711uxd.rs}` and tests
- `aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs}`
- `drivers/src/soc/rk3588_{soc,aux,thermal_fan}.rs`

Gate: secondary DP training, EDID, HPD, and dual-output operation pass, including unplug/replug and recovery. No 8K/FRL claim is made.

### P5 — Compute-only NPU backend

1. Choose Rocket unless the owner explicitly selects the proprietary RKNN stack after license review.
2. Implement NPU power/clock/reset, buffer mapping, and bounded job submission.
3. Add per-context model/tensor/fence ownership and last-close cleanup.
4. Add an `RknnBackend` behind `ComputeBackend`, with NEON fallback.
5. Prefer persistent model/tensor residency and graph- or stage-level submission over per-row jobs.
6. Prove no display API or presenter integration exists.

Primary touchpoints:

- New `drivers/src/npu/` and tests
- `port/src/devgpu.rs` or a dedicated compute backend used by its `#G/npu` dispatcher
- `sys/src/libstd_r9/examples/r9-infer/src/{backend.rs,model.rs,pipeline.rs}`
- `aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs}`, `aarch64/src/trap.rs`

Gate: a supported model completes inference with bounded tensor ownership and no display side effects. Cross-context access is denied, and drawing/render/present operations fail.

## 7. Parallel execution strategy

After P0, these workstreams can proceed concurrently in separate worktrees:

- VOP2/native HDMI (P1).
- Mali CSF/rendering (P2).
- NPU/Rocket (P5).
- Namespace, GPUI presenter, `r9-infer`, tests, and documentation.

P3 depends on P1 and P2. P4 depends on P3. Shared files—especially `devgpu.rs`, Orange Pi `board.rs`, feature registries, and `r9-infer`—need one integration owner each. Do not let two agents edit the same file in the same worktree.

## 8. Acceptance matrix

| Area | Required evidence |
|---|---|
| Device isolation | NPU has no drawing/render/present API and cannot register a presenter |
| Native HDMI | 1080p60, then supported 1440p/4K modes; no 8K requirement until FRL exists |
| Rendering | Textured GPUI/rio scenes with clipping, blending, occlusion, sweep, and resize |
| Presentation | Repeated atomic flips with no tearing and no buffer reuse before release |
| Memory | CPU-readback patterns expose cache or mapping errors under memory pressure |
| Hotplug | Unplug/replug, EDID changes, DPMS, and suspend/resume |
| Recovery | GPU reset and display recovery independently, with SimpleFB fallback |
| Secondary HDMI | DP training, EDID, HPD, and dual-output operation |
| NPU | Supported model inference, bounded tensor ownership, and no display side effects |
| Packaging | CSF hash/license present; no unreviewed proprietary `libmali` or `librknnrt` redistribution |

Every phase runs its host tests twice from clean worktrees. Full completion also requires physical Orange Pi 5 Pro evidence for display and NPU behavior; host mocks alone do not establish hardware completion.

## 9. Principal references

- [Orange Pi 5 Pro manual](https://orangepi.net/wp-content/uploads/2024/05/OrangePi_5_Pro_RK3588S_User-Manual_v1.1.pdf)
- [Rockchip RK3588 specification](https://www.rock-chips.com/a/en/products/RK35_Series/2022/0926/1660.html)
- [Panthor documentation](https://docs.kernel.org/gpu/panthor.html)
- [Mesa Panfrost support](https://docs.mesa3d.org/drivers/panfrost.html)
- [Rocket documentation](https://docs.kernel.org/accel/rocket/index.html)
- [Mesa Teflon](https://docs.mesa3d.org/teflon.html)
- [RKNN Toolkit2](https://github.com/airockchip/rknn-toolkit2)
- [VOP2 implementation](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/rockchip/rockchip_drm_vop2.c)
- [HDMI QP implementation](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/rockchip/dw_hdmi_qp-rockchip.c)
- [LT8711UXD bridge patch](https://lkml.iu.edu/2604.3/08926.html)
- [Orange Pi 5 Pro DTS](https://github.com/torvalds/linux/blob/master/arch/arm64/boot/dts/rockchip/rk3588s-orangepi-5-pro.dts)

## P0 implementation notes (2026-12-23)

P0 is scaffolding and firmware packaging only. It does not initialize or enable
Mali, VOP2, HDMI, DP, LT8711UXD, or the NPU, and it claims no physical hardware
success. All six accelerator flags remain disabled by default and SimpleFB
remains the default fallback until their phase gates pass.

P0 components:

- A capability-tagged accelerator registry (`AcceleratorKind`, capability bits,
  descriptors) rather than another hard-coded native backend beside V3D.
- CSF firmware packaging with a pinned SHA-256 and the Arm EULA; no `libmali`
  or `librknnrt` is added without a separate owner/license decision.
- Read-only FDT inventory of accelerators, clocks, resets, power domains,
  IOMMUs, and IRQs without MMIO access or hardware enablement.
- `#G/mali` and `#G/npu` namespace scaffolding, with compute-only NPU
  isolation: no drawing, rendering, presentation, scanout, blit, `bind-gpu`,
  mode, EDID, or damage API; no presenter or devdraw hook; no Venus capsets
  or VirtIO packet emulation; no migration format. Cross-context tensor access
  is denied and last close drains device-owned work.
- Owner approval of the `port/src` diff is required before namespace changes
  land; no push without explicit owner approval.

Host tests prove the portable cores and configuration plumbing only. Physical
Orange Pi 5 Pro evidence is required for final completion and remains pending
in [VERIFICATION.md](VERIFICATION.md). See [STATUS.md](STATUS.md) for workstream
status, decisions, and owner stops.
