# Orange Pi RV2 PowerVR research and pinned references

- **Research date:** 2026-12-23
- **Implementation plan:** [`PLAN.md`](PLAN.md)
- **Status:** references gathered; no RV2 r9 GPU implementation or hardware validation has occurred

## 1. Exact GPU and SoC integration

The Orange Pi RV2 uses the SpacemiT K1 SoC. Its integrated GPU is:

| Property | Value |
|---|---|
| Marketing/product name | Imagination PowerVR **BXE-2-32** |
| Architecture | PowerVR **Rogue**, B-Series |
| BVNC | **`36.29.52.182`** |
| Packed BVNC in the firmware header | **`0x0024001D003400B6`** |
| Mesa device ID | `0x36052182` |
| Core configuration reported by Mesa | One cluster, one raster pipe; `BXE-2-32 MC1` in other public reports |
| GPU clock in the K1 datasheet | Up to **819 MHz**; use approximately 819.2 MHz for initial bring-up |
| System-level cache | 32 KiB |
| MMIO base / range | `0xCAC00000`, length `0x80000` |
| Interrupt | PLIC IRQ **75** |
| Clock/reset/power | `CLK_GPU`, `RESET_GPU`, `K1_PMDOMAIN_GPU`, through APMU/syscon |
| Firmware processor | Dedicated MIPS32/microMIPS-class processor; **not the host RISC-V CPUs** |
| Rendering architecture | Tile-based deferred rendering (TBDR), geometry and fragment phases |
| API claims from the SoC datasheet | OpenCL 3.0, OpenGL ES 3.2, Vulkan 1.3; these are hardware/vendor-stack claims, not Mesa support claims |

Primary hardware references:

1. **SpacemiT K1 datasheet**, multimedia/GPU sections:
   <https://github.com/spacemit-com/docs-chip/blob/main/en/key_stone/k1/k1_docs/k1_ds.md>
2. **Orange Pi RV2 / K1 GPU device-tree patch**, including BVNC, address, IRQ, clocks, reset, power domain, and DMA ranges:
   <https://lore.freedesktop.org/imagination/20261015-orangepi-gpu-v1-2-03566a615660@gmail.com/T/>
3. **Upstream `img,powervr-rogue` DT binding**, which includes `spacemit,k1-gpu`, `img,img-bxe-2-32`, and `img,img-rogue`:
   <https://github.com/torvalds/linux/blob/master/Documentation/devicetree/bindings/gpu/img%2Cpowervr-rogue.yaml>
4. **Imagination BXE-2-32 product page**:
   <https://www.imaginationtech.com/product/img-bxe-2-32/>

The DT patch reports an end-to-end Linux kernel bring-up on hardware: power, clock, reset, firmware-ready handshake, DMA, IRQ/watchdog, and DRM device nodes. It does not establish a stable Mesa or r9 driver.

## 2. Firmware blob: exact download and verified identity

### Recommended manufacturer image

- **Repository:** `imagination/linux-firmware`
- **Branch:** `powervr`
- **Branch HEAD when checked:** `8a58f81883f7be458daa34e418cc4079f995b279`
- **Path:** `powervr/rogue_36.29.52.182_v1.fw`
- **Browser URL:**
  <https://gitlab.freedesktop.org/imagination/linux-firmware/-/blob/powervr/powervr/rogue_36.29.52.182_v1.fw>
- **Direct download URL:**
  <https://gitlab.freedesktop.org/imagination/linux-firmware/-/raw/powervr/powervr/rogue_36.29.52.182_v1.fw>
- **Commit-pinned download URL:**
  <https://gitlab.freedesktop.org/imagination/linux-firmware/-/raw/8a58f81883f7be458daa34e418cc4079f995b279/powervr/rogue_36.29.52.182_v1.fw>

The file was downloaded during this research and checked locally:

| Check | Result |
|---|---|
| Size | **126,976 bytes** (31 × 4 KiB) |
| SHA-256 | **`1ca06dd4c721751b45ab023ce35790d5245c4fed0d636dd03b973d1fea478e30`** |
| MD5 | `9caf157ef3e190be5948d1f7c7d34464` |
| Firmware info version | 3 |
| Header length | 48 bytes |
| Packed BVNC | `0x0024001D003400B6` = 36.29.52.182 |
| Firmware page size | 4096 |
| Flags | `0x1` = `PVR_FW_FLAGS_OPEN_SOURCE` |
| Firmware version | **1.1**, build **6976702** |
| Device-info size | 4096 bytes |
| Layout entries | 6, each 24 bytes |

Layout entries decoded from the image:

| Section | Base address | Maximum size | Allocation size | Allocation offset |
|---|---:|---:|---:|---:|
| `MIPS_CODE` | `0xC0000000` | `0x2F000` | `0x17000` | `0x0` |
| `MIPS_EXCEPTIONS_CODE` | `0x9FC02000` | `0x2000` | `0x1000` | `0x17000` |
| `MIPS_BOOT_CODE` | `0xBFC00000` | `0x1000` | `0x1000` | `0x18000` |
| `MIPS_PRIVATE_DATA` | `0xC0032000` | `0x8000` | `0x3000` | `0x0` |
| `MIPS_BOOT_DATA` | `0xBFC01000` | `0x1000` | `0x1000` | `0x3000` |
| `MIPS_STACK` | `0xCF600000` | `0x1000` | `0x1000` | `0x4000` |

This proves that the host-RISC-V board loads a **MIPS firmware image**. Do not execute it as a host-RISC-V binary and do not confuse it with the vendor DDK's differently packaged `rgx.fw.36.29.52.182` image.

The public container definition is in Linux `drivers/gpu/drm/imagination/pvr_fw_info.h`: 4 KiB blocks, info header in the final 4 KiB, layout table, device information, and `PVR_FW_FLAGS_OPEN_SOURCE`:
<https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/imagination/pvr_fw_info.h>

**Redistribution caution:** the open-source flag and public download do not, by themselves, document the binary's redistribution terms or corresponding-source availability. Before bundling it in r9 images or the repository, locate and record the applicable license/provenance and update `THIRD_PARTY_LICENSES.md`. Until then, fetch it as a pinned external input and do not commit the blob.

### Vendor DDK firmware is a different input

Public vendor-stack references also mention `rgx.fw.36.29.52.182` and `rgx.sh.36.29.52.182`. Those belong to the proprietary DDK/uAPI and must not be substituted for the mainline `rogue_36.29.52.182_v1.fw` container. The r9 implementation in this plan targets the **mainline open kernel/FWIF/Mesa contract**, not the closed DDK contract.

## 3. Mesa PowerVR status and source map

### Current support status

Mesa's official PowerVR documentation lists **BXE-2-32 / 36.29.52.182 as “unsupported and not under active development.”** Device information and firmware exist, but there is no support guarantee. Experimental loading requires:

```sh
PVR_I_WANT_A_BROKEN_VULKAN_DRIVER=1
```

Reference: <https://docs.mesa3d.org/drivers/powervr.html>

Mesa `main` was at `f725b21c8d5c0e3498ff119969902a69f859c844` when checked. Its BXE-2-32 device file is:

- `src/imagination/common/device_info/bxe-2-32.h`
- <https://gitlab.freedesktop.org/mesa/mesa/-/blob/main/src/imagination/common/device_info/bxe-2-32.h>

The file identifies Rogue/B-Series, one cluster and one raster pipe, and the BXE-specific feature/quirk/enhancement set. Do not infer support from the presence of that file.

Mesa 25.3 added the device information through MR !37790:
<https://gitlab.freedesktop.org/mesa/mesa/-/merge_requests/37790>

### Userspace components to use as references

Mesa source tree guide: <https://docs.mesa3d.org/sourcetree.html>

| Component | Path and purpose |
|---|---|
| Device information | `src/imagination/common/device_info/` — BVNC features, enhancements, quirks |
| Vulkan driver | `src/imagination/vulkan/` — Vulkan objects, VM mappings, contexts, jobs, synchronization, images, pipelines |
| PCO shader compiler | `src/imagination/pco/` — NIR/SPIR-V toward PowerVR USC code |
| PDS compiler | `src/imagination/pdsc/` — Programmable Data Sequencer programs |
| Control-stream generator | `src/imagination/csbgen/` — XML to pack/unpack code for CR, VDM, CDM, PDS, PPP, PBESTATE, TEXSTATE, IPF, LLS |
| DRM shim | `src/imagination/drm-shim/` — offline device emulation, compiler tests, control-stream dumps |
| Trace support | `src/imagination/ds/` — data sources for `u_trace` |

CSBGEN documentation: <https://docs.mesa3d.org/drivers/powervr/csbgen.html>

For offline work, Mesa documents:

```sh
meson setup build -Dvulkan-drivers=imagination -Dtools=drm-shim
export LD_PRELOAD=$PWD/build/src/imagination/drm-shim/libpowervr_noop_drm_shim.so
export PVR_SHIM_DEVICE_BVNC=36.29.52.182
export PVR_I_WANT_A_BROKEN_VULKAN_DRIVER=1
```

The shim is an oracle for compiler/control-stream behavior, not proof that hardware works.

OpenGL ES is provided through **Zink** on top of the Vulkan driver. There is no separate native PowerVR OpenGL implementation to port.

## 4. Linux `drm/imagination` reference map

Upstream driver documentation: <https://docs.kernel.org/gpu/imagination/index.html>
UAPI documentation: <https://docs.kernel.org/gpu/imagination/uapi.html>
Source: <https://github.com/torvalds/linux/tree/master/drivers/gpu/drm/imagination>

Linux `master` was at `9a88e54b751d5e6e155aee61bcae29cef695724c` when checked. The documentation's actively supported list does not include BXE-2-32; K1 enablement remains experimental/patch-dependent.

Important files:

| Area | Files |
|---|---|
| Probe, BVNC support, firmware name | `pvr_drv.c`, `pvr_device.c`, `pvr_device_info.c` |
| Firmware container, loading, boot, ready handshake | `pvr_fw.c`, `pvr_fw.h`, `pvr_fw_info.h`, `pvr_fw_startstop.c` |
| Firmware processor specifics | `pvr_fw_mips.c` and `pvr_vm_mips.c` for this BVNC; `pvr_fw_riscv.c` is for other devices, not this image |
| Public host/firmware ABI | `pvr_rogue_fwif*.h`, `pvr_rogue_cr_defs*.h` |
| Kernel and firmware CCBs | `pvr_ccb.c`, `pvr_ccb.h`, `pvr_cccb.c`, `pvr_cccb.h` |
| Contexts and job types | `pvr_context.c`, `pvr_job.c`, `pvr_queue.c` |
| Buffer objects and firmware objects | `pvr_gem.c`, `pvr_gem.h` |
| MMU/VM | `pvr_mmu.c`, `pvr_vm.c`, `pvr_vm_mips.c` |
| Render HWRT and free lists | `pvr_hwrt.c`, `pvr_free_list.c` |
| Power and recovery | `pvr_power.c`, `pvr_fw_trace.c`, `pvr_dump.c` |
| Static streams | `pvr_stream.c`, `pvr_stream_defs.c` |

The public UAPI includes buffer objects, VM contexts/maps, render/compute/transfer contexts, free lists, HWRT datasets, and `DRM_IOCTL_PVR_SUBMIT_JOBS`. Job types are geometry, fragment, compute, and fragment transfer. Geometry and fragment jobs are paired for TBDR/partial-render handling.

Public command-structure reference with payload roles and sizes:
<https://noblobs-docsclean.github.io/Imagination_BXE-2-32/command-structs.html>

That reference confirms an important implementation boundary: the host/Mesa prepares most register values and control streams; firmware primarily schedules, copies prepared values, and kicks the relevant data master. R9 still needs the correct MMU, memory objects, HWRT, control streams, shaders, and synchronization—it cannot just forward Vulkan calls.

## 5. Optional clean-room firmware and documentation

The NoBlobs project provides a GPLv3 clean-room firmware implementation and extensive public notes:

- <https://github.com/NoBlobs/Imagination_Rogue>
- Main at `84a24f81c5bda2f3207100c936fd2b01936d880f` when checked
- BXE-2-32 documentation: <https://noblobs-docsclean.github.io/Imagination_BXE-2-32/>
- Board acceptance oracle: <https://noblobs-docsclean.github.io/Imagination_BXE-2-32/board-testing-oracle.html>
- Test results: <https://noblobs-docsclean.github.io/Imagination_BXE-2-32/vkfwtest-results.html>

Its README reports firmware boot, trace, KCCB, runtime PM, Vulkan enumeration, compute, transfer, and HWR working, but **geometry and fragment kicks not implemented** in that clean-room firmware. Treat it as a secondary reference, not as a drop-in solution for r9's 3D renderer or as evidence that r9 works.

The documentation is useful for MIPS memory translation, register maps, firmware scheduling, power/HWR, and acceptance tests. Respect its clean-room/provenance boundaries and licenses. The baseline r9 plan uses the manufacturer image above; evaluating the clean-room image is a separate later experiment.

## 6. Hardware-validation cautions from the references

The NoBlobs acceptance guide records several K1-specific cautions worth carrying into r9 tests:

- Use approximately **819.2 MHz** initially; 1 GHz has shown intermittent errors at stock voltage.
- Do not read GPU MMIO while the power island is off.
- Marginal DDR can cause command-data corruption that resembles firmware bugs.
- K1 bus/CPU address translation is not a flat physical map; incorrect direct CPU access can lock the SoC.
- Validate both output and trace. A zero exit status can hide a discarded command or recovery.
- Test cold boot, geometry, fragment, compute, transfer, PB OOM/partial render, runtime PM, and controlled HWR.

These are secondary experimental observations, so r9 should verify each on the actual RV2 rather than treating them as guaranteed errata.

## 7. Architectural conclusion for r9

**VirtIO-GPU Venus and native PowerVR are different contracts.**

- Venus is a virtio capability-set/Vulkan wire protocol consumed by a virtual-machine host.
- The RV2 GPU consumes PowerVR firmware, MMU mappings, FWIF client commands, data-master control streams, and USC/PDS shader binaries.
- The BXE-2-32 does not consume Venus packets, SPIR-V, or Vulkan API calls directly.

The appropriate r9 model is the existing **native V3D split**, not the VirtIO `GpuBackend` controlq abstraction:

- Implement a native `PowerVrPresenter`/`PowerVrDevice` following `ScenePresenter`, `V3dPresenter`, and `V3dDevice`.
- Implement a native kernel BO/MMU/job/fence backend and a native namespace such as `#G/pvr/{ctl,info,fence,stats}`.
- Refactor GPUI's packed scene-family buffers and atlas uploads into a backend-neutral form, then generate native PowerVR data directly.
- Preserve the existing Virtio-Venus transport separately; do not intercept opaque `SUBMIT_3D` packets or put a Vulkan parser in the kernel.

The current GPUI Venus path is not a complete renderer to translate: it lacks embedded GPUI shaders and pipeline creation, does not emit atlas uploads, and uses a private sketch encoder distinct from the real `protocol.rs` Venus subset. The native plan therefore builds the actual renderer. Unmodified GFX-05 compatibility is a separate userland translation milestone based on `protocol.rs`, not a requirement for the first native triangle.
