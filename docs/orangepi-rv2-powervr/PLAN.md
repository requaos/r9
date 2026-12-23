# Orange Pi RV2 native PowerVR `#G` implementation plan

- **Status:** implementation plan from source research; no r9 RV2 GPU implementation or hardware validation has occurred
- **Written:** 2026-12-23
- **Baseline when written:** `main` at `23c2ae00`
- **Research and pinned sources:** [`REFERENCES.md`](REFERENCES.md)
- **Execution handoff:** [`HANDOFF.md`](HANDOFF.md)
- **Target:** Orange Pi RV2 / SpacemiT K1 / PowerVR BXE-2-32 / BVNC `36.29.52.182`

## 1. Goal

Implement a native r9 `#G` backend for the Orange Pi RV2's PowerVR BXE-2-32, using Linux `drm/imagination`, Mesa `pvr`, PCO/PDSC, CSBGEN, and the public FWIF ABI as references.

The desired end state is:

1. RV2 powers, clocks, resets, and identifies the GPU safely.
2. R9 validates and loads the pinned manufacturer firmware and reaches the firmware-ready handshake with trace evidence.
3. R9 provides GPU virtual memory, host-visible blobs, contexts, jobs, fences, power management, and recovery.
4. A native offscreen triangle renders with exact readback pixels.
5. Representative GPUI scenes render through a new native `ScenePresenter` without requiring a VirtIO host; unmodified GFX-05 compatibility is a separate userland milestone.
6. Existing VirtIO-GPU Venus support on x86_64 and aarch64 remains unchanged.
7. Runtime power-off/resume and controlled hardware recovery are demonstrated on the physical RV2.

The first milestones are deliberately small: firmware-ready, a transfer job, a compute job, one triangle, then GPUI. Do not begin with a full Vulkan implementation or the entire desktop.

## 2. Architectural decision: native PowerVR backend, not a Venus host

Venus is a VirtIO-GPU capability-set/Vulkan wire protocol. The BXE-2-32 does not consume Venus packets. It uses:

- K1 APMU clock/reset/power sequencing and PLIC interrupt delivery.
- A MIPS firmware image in the mainline `.fw` container.
- Firmware interface (FWIF) structures and kernel/client circular command buffers.
- GPU virtual memory and firmware objects.
- Geometry, fragment, compute, and transfer jobs.
- VDM/CDM/PDS/PPP/PBE/TEXSTATE control streams and register values.
- USC/PDS shader binaries produced through Mesa's compiler stack.

Therefore, follow the existing **native V3D `ScenePresenter` split**, not the VirtIO `GpuBackend` controlq abstraction. Do not put Linux, Mesa, a Venus host, a proprietary DDK, or a Vulkan parser in the r9 kernel.

### Recommended backend shape

```text
GPUI Scene / native triangle / future clients
              │
              ▼
Backend-neutral ScenePresenter and packed scene data
              │
       ┌──────┴────────┐
       ▼               ▼
Existing software   Native PowerVR
and V3D presenters  PowerVrPresenter
                    (new)
                       ├─ native BO/MMU/context/job builder
                       ├─ offline PCO/PDSC shader package
                       ├─ CSBGEN-derived control streams
                       └─ backend-tagged surface handles
       ▼               ▼
SimpleFB/V3D      RV2 native #G/pvr driver
                       ├─ K1 power/clock/reset/IRQ/DMA
                       ├─ firmware loader and FWIF
                       ├─ MMU / blobs / contexts / CCBs
                       ├─ geometry / fragment / compute / transfer
                       └─ fences / trace / power / HWR

Existing VirtIO Venus transport and GpuBackend remain separate.
```

Use a native namespace such as `#G/pvr/{ctl,info,fence,stats}` and an explicit `pvr` backend identifier. Do not claim `capset=venus` for native hardware or implement PowerVR as `GpuBackend`, which would require faking VirtIO features and parsing opaque `SUBMIT_3D` packets in the kernel.

### Compatibility policy

- Implement `PowerVrPresenter` and `PowerVrDevice` following `ScenePresenter`, `V3dPresenter`, and `V3dDevice`.
- Refactor `SceneBatcher` so packed family instances and atlas uploads are backend-neutral; PowerVR consumes them directly instead of translating the incomplete GPUI `wire.rs` stream.
- Build the actual GPUI pipelines and atlas upload path. The current Venus sketch has no embedded GPUI shaders or pipeline creation and emits no atlas upload commands, so it is not a complete renderer to copy.
- Keep the real `protocol.rs` Venus subset and its ringless transport separate for existing Virtio clients and for a later, userland-only GFX-05 compatibility translator.
- Use backend-tagged surface handles rather than treating a PowerVR GPU virtual address as a VirtIO `gpu_res_id`.
- Do not advertise Venus `state.bin` migration for PowerVR until equivalent native object/job state exists.
- Do not require a Venus-wire compatibility translator for the first native triangle.

## 3. Pinned hardware, firmware, and reference inputs

### Hardware contract

- GPU: PowerVR BXE-2-32, Rogue B-Series.
- BVNC: `36.29.52.182`; packed `0x0024001D003400B6`.
- MMIO: `0xCAC00000..0xCAC80000`.
- IRQ: 75.
- Clock/reset/power: `CLK_GPU`, `RESET_GPU`, `K1_PMDOMAIN_GPU`.
- Initial clock: approximately 819.2 MHz, not an experimental overclock.
- One cluster and one raster pipe in Mesa's device information.
- Firmware processor: MIPS/microMIPS, not host RISC-V.
- K1 DMA/address translation must come from the validated FDT and K1 rules, not a flat physical-memory assumption.

### Firmware input

Use only this image for the initial implementation:

```text
https://gitlab.freedesktop.org/imagination/linux-firmware/-/raw/8a58f81883f7be458daa34e418cc4079f995b279/powervr/rogue_36.29.52.182_v1.fw
size    = 126976
sha256  = 1ca06dd4c721751b45ab023ce35790d5245c4fed0d636dd03b973d1fea478e30
md5     = 9caf157ef3e190be5948d1f7c7d34464
version = 1.1 build 6976702
```

The image has firmware info v3, the open-source flag, and six MIPS layout entries. Full details are in `REFERENCES.md`.

Before bundling, document its redistribution license/provenance and update `THIRD_PARTY_LICENSES.md`. Until that review is complete, use a pinned external fetch and do not commit the binary.

### Reference implementations

Pin and record the actual revisions used for each comparison:

- Linux `drm/imagination`, baseline `9a88e54b751d5e6e155aee61bcae29cef695724c`.
- Mesa, baseline `f725b21c8d5c0e3498ff119969902a69f859c844`.
- Imagination firmware branch `8a58f81883f7be458daa34e418cc4079f995b279`.
- Optional NoBlobs documentation/firmware `84a24f81c5bda2f3207100c936fd2b01936d880f`.

Mesa officially labels this BVNC unsupported/experimental. Use it as a reference implementation and oracle, not as a stability guarantee.

## 4. Dependencies and parallel work

### Hard dependencies

The GPU work depends on the relevant parts of `docs/orangepi-rv2-storage-installer/PLAN.md`:

- A1: RV2 platform, UART, FDT RAM/reserved memory, and serial boot.
- A2: K1 DMA-capable device infrastructure and stable block/device model where applicable.
- A3: enough RISC-V userland/image support to run native GPU tests and GPUI.
- The required file/mapping syscall ABI: open/read/write/close, process/FD lifetime, `segattach_fd`/`segdetach`, and blocking fence waits. The baseline RISC-V syscall dispatcher is still mostly unimplemented, so a boot banner alone is insufficient.
- Native `#G`/`#i` publication and a SimpleFB or native display path with framebuffer geometry, pitch, format, and dirty flush. PowerVR job execution and display scanout are separate drivers.
- GPU-specific DMA windows and pools sized for firmware, CCBs, framebuffers, HWRT, control streams, and atlases. The generic 4 MiB pool is smaller than GPUI's documented 4 MiB mono + 16 MiB RGBA atlas footprint alone.

Offscreen GPU work does not require NVMe, the multi-disk installer, HDMI, or a display server. Develop it with a minimal serial/paqfs image and readback buffers.

### Parallelizable work

These may start before the RV2 r9 boot is ready:

- Firmware parser/validator and packaging.
- Public FWIF/CR structure generation and layout tests.
- Linux/Mesa reference-stack setup and drm-shim oracle.
- Backend-neutral `ScenePresenter`/packed-scene refactoring and host mocks.
- Offline shader/control-stream tooling.
- K1 power/clock/reset code reviewed against the FDT patch.

Physical MMIO, firmware boot, and job execution wait for the A1 serial platform checkpoint.

## 5. Execution phases

### Phase 0 — Reproduce and pin the reference oracle

1. Check out the pinned Linux, Mesa, and firmware revisions; record any intentional updates in `EXECUTION.md`.
2. Verify the firmware's hashes and decode its header/layout with an independent host tool.
3. Prepare a Linux RV2 environment containing:
   - K1 APMU power-domain support and the GPU DT node.
   - `spacemit,k1-gpu`, `img,img-bxe-2-32`, `img,img-rogue`.
   - `powervr.exp_hw_support=1` for the experimental BVNC.
   - Firmware at `/lib/firmware/powervr/rogue_36.29.52.182_v1.fw`.
4. Build Mesa with `-Dvulkan-drivers=imagination -Dtools=drm-shim` and use `PVR_I_WANT_A_BROKEN_VULKAN_DRIVER=1` for experimental tests.
5. On hardware, verify firmware-ready, DRM nodes, and `vulkaninfo --summary` before attempting rendering. Capture `dmesg` and firmware trace.
6. Build a minimal test ladder: transfer, deterministic compute, one triangle, multi-frame triangle, PB OOM/partial render, runtime PM, controlled HWR. Reuse public `vkfwtest`/dEQP cases where practical.
7. Configure drm-shim with `PVR_SHIM_DEVICE_BVNC=36.29.52.182` for offline compiler and control-stream tests.
8. Capture reference artifacts for the exact workloads r9 needs:
   - FWIF client commands and prepared register blocks.
   - VDM/CDM/PDS control streams.
   - Static context state.
   - HWRT/free-list configuration.
   - PCO USC and PDSC PDS binaries.
   - Job/fence ordering and firmware trace.

**Exit:** a reproducible reference stack and versioned oracle artifacts, with hardware claims separated from drm-shim claims.

### Phase 1 — Firmware tooling and packaging

1. Implement a host-side firmware inspector that validates:
   - Exact expected hash for the pinned image.
   - 4 KiB total alignment and final info block.
   - Info version 3, header length, entry count/size, packed BVNC, flags, version, and device-info size.
   - Layout entry types, address ranges, allocation ranges, overflow, and overlap.
   - Expected MIPS section IDs for this BVNC.
2. Emit a deterministic report suitable for build logs and `EXECUTION.md`.
3. Add negative tests for truncation, bad magic/version/BVNC, overlap, overflow, wrong architecture, and wrong hash.
4. Add a pinned Nix fetch/input with the SHA-256 above. Do not fetch an unversioned branch tip during builds.
5. Stage the image as `/lib/firmware/powervr/rogue_36.29.52.182_v1.fw` in the test initrd/image only after license review.
6. Keep the vendor DDK `rgx.fw.*` format out of this pipeline.

**Exit:** reproducible firmware acquisition and validation with malformed-input tests and documented redistribution status.

### Phase 2 — K1 platform, power, MMIO, IRQ, and DMA

1. Add the RV2 GPU FDT node or consume the validated upstream-equivalent node; do not silently reuse QEMU `virt` GPU assumptions.
2. Implement APMU GPU power-domain sequencing, `CLK_GPU`, `RESET_GPU`, and IRQ 75 registration.
3. Check power-domain status before every direct MMIO sampling path; never read GPU registers while the island is off.
4. Map `0xCAC00000` with device-memory attributes and implement bounded 32/64-bit register accessors with explicit barriers.
5. Implement K1 DMA translation and non-coherent cache maintenance for shared command buffers, FW objects, shaders, and readback buffers.
6. Reserve suitable low/device-visible memory for firmware and CCBs. Do not fall back to unreachable high DMA addresses.
7. Read and log the hardware BVNC and reject anything other than `36.29.52.182` until another device is deliberately supported.
8. Add host tests for address translation and register-access validation, then physical read-only identification evidence.

**Exit:** two RV2 boots with safe power/clock/reset and matching BVNC, without firmware or job submission.

### Phase 3 — Public ABI generation and firmware boot

1. Generate or manually encode Rust representations of the public ABI from:
   - `pvr_fw_info.h`
   - `pvr_rogue_fwif*.h`
   - `pvr_rogue_cr_defs*.h`
   - `pvr_rogue_fwif_client*.h` and check headers
2. Preserve required attribution/licenses. Add size/offset/alignment tests against the public C headers rather than relying on Rust layout guesses.
3. Implement firmware loading into device-visible memory, MIPS boot data/code placement, and the documented start sequence, using `pvr_fw_mips.c` and `pvr_vm_mips.c` as this BVNC's references rather than `pvr_fw_riscv.c`.
4. Allocate and initialize shared FW objects, kernel CCB, firmware CCB, trace buffer, and synchronization fields.
5. Reach the firmware-started handshake and decode the reported v1.1 build 6976702 identity.
6. Implement firmware trace decoding before submitting jobs. A ready string without trace is not enough for later acceptance.
7. Add timeout, malformed-response, and power-failure paths with safe shutdown.

**Exit:** two cold boots reaching firmware-ready with clean trace, no poll faults, and no MMU/BIF/FW faults.

### Phase 4 — KCCB/FWCCB, power, and recovery foundation

1. Implement KCCB slot reservation/submission/completion and FWCCB processing with ring-wrap and timeout tests.
2. Implement required power, MMUCACHE, cleanup, and context commands using the public FWIF definitions.
3. Add watchdog handling, firmware fault reporting, and controlled reset sequencing.
4. Implement idle -> power off -> warm boot and verify that shared objects are recreated or preserved as required.
5. Add HWR logging and context-reset notification before graphics jobs. Do not hide a discarded/reset job behind a successful return code.
6. Exercise repeated power cycles and command-slot reuse with no job submission beyond safe control commands.

**Exit:** reliable control-command round trips, trace, power-off/resume, and controlled recovery on the RV2.

### Phase 5 — MMU, blobs, contexts, and synchronization

1. Implement GPU page tables, VM contexts, mappings, permissions, and cache maintenance from `pvr_mmu.c`/`pvr_vm.c` semantics.
2. Implement buffer/firmware objects with host-visible and PM/FW-only policies matching the public UAPI.
3. Map native buffer objects and GPU virtual addresses into a backend-tagged surface/blob model. Audit staging explicitly: the current Venus `segattach` ring is documented as guest kernel frames, not the host blob's actual aperture, so do not assume existing GPUI writes already reach device-visible memory.
4. Implement render, compute, and transfer contexts and their firmware context data.
5. Implement native fences/timeline values and map them to the existing `#G` fence file behavior.
6. Test split RAM, address-translation boundaries, unmapped access, cache coherency, context teardown, and fence ordering.

**Exit:** CPU/GPU shared-buffer tests and context/fence lifecycle tests pass without graphics jobs.

### Phase 6 — First transfer and compute jobs

Start with simpler data masters before TBDR geometry/fragment.

1. Implement client CCB allocation, command headers, job references, dependencies, and completion.
2. Implement transfer jobs and their prepared register blocks. Use a small non-power-of-two source/destination pattern and exact CPU readback.
3. Implement compute contexts/jobs and a deterministic SSBO workload.
4. Use Mesa-produced compute shader/control-stream artifacts for the first run; compare native commands against the oracle.
5. Require both correct output and trace showing the expected TQ/CDM kick with no discarded command or HWR.
6. Add timeout, bad-address, and post-reset clean-job tests.

**Exit:** transfer and deterministic compute jobs pass twice with exact output and matching trace.

### Phase 7 — Offline shader and control-stream toolchain

1. Use Mesa PCO/PDSC on the host to compile the small shader set required by r9. Do not port NIR/LLVM/Mesa into the guest for the first renderer.
2. Produce a versioned native shader package containing:
   - BVNC and required feature/quirk/enhancement set.
   - PCO/PDSC and Mesa revisions.
   - USC/PDS binaries and static programs.
   - Expected control-stream/static-state hashes.
3. Generate Rust pack/unpack code from the public CSBGEN XML where practical; otherwise implement the small required subset with byte-level golden tests.
4. Capture Mesa drm-shim output for every shader/workload and compare generated r9 streams byte-for-byte or field-for-field with explained differences.
5. Reject incompatible shader packages at load time rather than risking undefined GPU execution.
6. Keep a path for later runtime compilation, but do not make it a dependency for GPUI.

**Exit:** deterministic offline shader/control-stream packages for the initial triangle and GPUI subset.

### Phase 8 — Geometry, fragment, HWRT, and the first triangle

1. Implement HWRT datasets, render-target state, free lists, region headers, TPC/VHEAP/RTC/MLIST state, and paired geometry/fragment jobs.
2. Start with a deliberately narrow configuration:
   - One cluster/raster pipe.
   - One RGBA8 color target.
   - No depth, MSAA, layers, TFBC, ASTC, or compute overlap.
   - 16×16 tiles as indicated by the device information.
   - One simple vertex/index pattern and solid-color fragment shader.
3. Implement VDM geometry and fragment control streams and prepared register blocks from the oracle.
4. Submit paired jobs and read back the color target with exact expected pixels.
5. Add multi-frame rendering with HWRTData alternation.
6. Add PB OOM/free-list growth and partial-render handling only after the basic triangle is stable; use a heavy geometry case to prove it.
7. Add depth/stencil and other GPUI-required state only when the corresponding tests require them.

**Exit:** one triangle and repeated multi-frame rendering pass twice with exact pixels and TA/3D trace, followed by a partial-render checkpoint.

### Phase 9 — Native `ScenePresenter` and `#G/pvr` integration

1. Implement `PowerVrDevice` and `PowerVrPresenter` following the existing `V3dDevice`/`V3dPresenter` and `ScenePresenter` seams, plus a namespace transport over `#G/pvr/{ctl,info,fence,stats}`.
2. Refactor `SceneBatcher` so packed family instances and atlas uploads are backend-neutral. Do not translate the incomplete GPUI `wire.rs` sketch stream.
3. Implement the actual GPUI shader modules, pipelines, descriptor/texture bindings, and atlas upload path using the offline package; these are missing from the current Venus sketch and must be built explicitly.
4. Map native buffer objects to backend-tagged surface handles and native job completion to native fence files. Do not pass a PowerVR GPU VA off as a VirtIO `gpu_res_id`.
5. Add an explicit native capability report including BVNC, FWIF version, supported job types, formats, and limits.
6. Return `Enotimp`/`Enotsup` for unsupported operations rather than silently accepting and dropping them.
7. Preserve existing Virtio Venus `protocol.rs`, `GpuBackend`, and golden tests unchanged; keep Venus `state.bin` migration disabled for PowerVR.
8. Add native host-mock tests for operation translation, resource lifetime, atlas uploads, unsupported features, and fence behavior.

**Exit:** GPUI can select native PowerVR through `ScenePresenter`, with real pipelines and atlas uploads and no regression to existing Venus/V3D/software backends.

### Phase 10 — GPUI and display integration

1. Inventory the exact GPUI operations and prove each has a native implementation or explicit fallback.
2. Implement required quad/texture/blend/scissor/atlas/shadow pipelines using the offline shader package.
3. Run a native triangle equivalent to GFX-05 first, then representative GPUI scenes and glyph masks.
4. Compare readback pixels against the existing software or Virtio renderer with documented tolerances.
5. Initially present through the existing simplefb/CPU-visible framebuffer path. Keep display/HDMI/MIPI work separate from GPU job execution.
6. Add native double buffering and flip following the V3D presenter model, then evaluate zero-copy scanout and K1 display write-back. Do not make zero-copy display a prerequisite for the first native desktop.
7. Integrate external surfaces only with explicit native export/import handles; the current compositor does not pass `frame.gpu_surfaces` to its presenter, so this is new work rather than an existing portable path.
8. Measure sustained frame completion, memory growth, and fence latency without making performance claims before correctness is established.

**Exit:** a native triangle and representative GPUI scenes render on RV2 with correct output and no faults, while existing software/simplefb remains a working fallback.

### Phase 10A — Optional unmodified GFX-05 Venus compatibility

This is a separate userland compatibility milestone, not a requirement for the native GPUI renderer.

1. Implement a userland translator for the real `r9-venus/src/protocol.rs` subset, with Vulkan object tracking, memory export semantics, reply streams, queue/fence behavior, and offline SPIR-V to USC/PDS compilation.
2. Reuse the native PowerVR backend; do not move this translator into the kernel.
3. Run unmodified GFX-05 and compare its pixels and fence behavior with the Virtio Venus result.
4. Do not claim compatibility with the older GPUI `wire.rs` private sketch format unless a separate formal codec and tests are added.

**Exit:** optional unmodified GFX-05 compatibility is demonstrated without confusing it with full Venus or GPUI `wire.rs` compatibility.

### Phase 11 — Hardening and acceptance

1. Implement and test runtime PM during idle and resume on the next job.
2. Inject a controlled fault/lockup in a disposable context; verify HWR, context-reset notification, free-list reconstruction where needed, and a subsequent clean render.
3. Test malformed mappings, out-of-bounds access, queue wrap, context teardown with active jobs, and repeated device create/destroy.
4. Run sustained transfer/compute/render stress and repeated power cycles with trace checks.
5. Verify that no unsupported operation is silently discarded and no successful fence is reported for failed work.
6. Document final supported formats, job types, limitations, firmware provenance, and recovery behavior.

**Exit:** power/HWR/stress acceptance passes twice with output and trace evidence.

## 6. Suggested implementation layout

Re-ground this against the executing checkout and preserve existing naming patterns.

| Area | Proposed location or action |
|---|---|
| Generic PowerVR driver | `drivers/src/gpu/pvr/` |
| BVNC/features | `drivers/src/gpu/pvr/device_info.rs` |
| MMIO/register definitions | `drivers/src/gpu/pvr/regs*.rs` |
| Firmware container/boot | `drivers/src/gpu/pvr/{fw_info,fw}.rs` |
| Public FWIF/client ABI | `drivers/src/gpu/pvr/fwif*.rs` |
| CCBs and jobs | `drivers/src/gpu/pvr/{ccb,job,queue}.rs` |
| MMU/VM/blobs | `drivers/src/gpu/pvr/{mmu,vm,gem}.rs` |
| HWRT/free lists | `drivers/src/gpu/pvr/{hwrt,free_list}.rs` |
| Power/trace/recovery | `drivers/src/gpu/pvr/{power,trace,reset}.rs` |
| K1 integration | RV2 platform code plus `drivers/src/soc/k1_soc.rs` as appropriate |
| Native userland presenter/device | `sys/src/lib/r9-gpui/src/pvr/`, following `v3d/` and `ScenePresenter`; keep `r9-venus` separate |
| Firmware inspector | A small host tool under `tools/` or `xtask` |
| Shader/control-stream packaging | Host-side `xtask`/tooling with versioned generated artifacts |
| Evidence | `docs/orangepi-rv2-powervr/EXECUTION.md` and untracked `target/gates/orangepi-rv2-powervr/` |

Keep unsafe code out of new driver cores where the repository uses `#![forbid(unsafe_code)]`. Isolate any unavoidable MMIO/FFI boundary and document it in `UNSAFE-AUDIT.md`.

## 7. Verification strategy

### Host tests

- Firmware golden and malformed-input tests.
- Public structure size/offset/alignment tests against C headers.
- K1 address-translation and DMA-boundary tests.
- CCB wrap, slot, timeout, dependency, and fence tests.
- MMU map/unmap/permission and context-lifetime tests.
- CSBGEN/control-stream golden comparisons against Mesa drm-shim.
- Shader-package compatibility and corruption rejection.
- Backend-neutral API and Virtio Venus regression tests.
- Mocked failure injection for power, firmware, MMU, jobs, and recovery.

### Physical RV2 checkpoints

Run each applicable checkpoint twice and record both output and trace:

1. BVNC identification and safe power sequencing.
2. Firmware v1.1 ready with no faults.
3. KCCB/FWCCB control commands and power cycles.
4. Shared-buffer/MMU coherency.
5. Transfer with exact NPOT pattern.
6. Deterministic compute output.
7. Single triangle and multi-frame triangle.
8. PB OOM/partial render.
9. Native triangle and representative GPUI scenes; optional unmodified GFX-05 compatibility.
10. Runtime PM resume and controlled HWR with clean subsequent render.

Reject a checkpoint on any unexplained discarded command, BIF/MMU/FW fault, device loss, stale output, or false successful fence.

### Reference comparisons

- Compare native commands/control streams to the pinned Linux/Mesa oracle.
- Where possible, compare final pixels with the software or Virtio renderer.
- Record all intentional differences and why they are valid for the narrower r9 subset.
- Do not use drm-shim success as hardware evidence or Linux success as r9 success.

## 8. Acceptance criteria

The complete initial implementation is accepted when:

1. The pinned firmware is license-documented, hash-verified, staged reproducibly, and loads on RV2.
2. R9 reaches firmware-ready with trace and no faults on two consecutive cold boots.
3. Native MMU, blobs, contexts, CCBs, jobs, and fences work with host and hardware tests.
4. Transfer and compute jobs produce exact output and expected trace.
5. A native triangle and multi-frame rendering produce exact pixels, including required partial-render handling.
6. `ScenePresenter` supports native PowerVR with real pipelines and atlas uploads, without changing existing Virtio Venus or V3D behavior.
7. A native triangle and representative GPUI scenes work on RV2 with a functioning software/simplefb fallback; any unmodified GFX-05 result is reported separately as the optional compatibility milestone.
8. Runtime PM and controlled HWR recover with a subsequent clean render.
9. Documentation records supported operations, limitations, firmware provenance, and all remaining experimental behavior.

## 9. Explicit non-goals for the initial implementation

- A complete Vulkan, OpenGL, OpenCL, or Zink implementation.
- Porting Mesa, NIR, LLVM, Linux DRM, or the proprietary DDK into r9.
- A Venus host or full Venus-wire translator in the kernel; unmodified GFX-05 and GPUI `wire.rs` compatibility are separate userland efforts, not prerequisites for the native renderer.
- Rewriting the GPU firmware; the optional NoBlobs firmware is a separate experiment.
- Vendor DDK/uAPI compatibility or use of `rgx.fw.*` packaging.
- Multi-core scheduling, GPU virtualization, compute/3D overlap, MSAA, layered rendering, TFBC/ASTC, or advanced preemption unless required by the GPUI subset.
- Runtime shader compilation in the guest for the first renderer.
- HDMI/MIPI display-driver work or zero-copy scanout as a prerequisite for offscreen rendering.
- VPU/video encode/decode work.
- Performance or conformance claims beyond the implemented/tested subset.
