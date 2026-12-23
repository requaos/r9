# Execution Handoff Prompt — Orange Pi 5 Pro GPU and Compute-Only NPU

You are the implementation agent for the Orange Pi 5 Pro GPU/display/NPU program in:

  /Users/neilskinner/code/r9

Execute the approved plan; do not replace it with a new architecture.

## Read first

1. docs/orangepi5pro-gpu-npu/README.md — authoritative scope, hardware/firmware findings, device boundary, phases, and acceptance matrix.
2. docs/bare-metal-targets-orangepi5-rv2.md — board hardware inventory.
3. port/src/devgpu.rs — Venus contexts and native V3D backend patterns.
4. port/src/devdraw.rs — `Framebuffer2D` scanout seam.
5. drivers/src/gpu/ and drivers/src/display/ — existing driver organization and tests.
6. aarch64/src/platform/orangepi5pro/{board.rs,drivers.rs} — current SimpleFB, MMIO, DMA, and FDT integration.
7. sys/src/lib/r9-gpui/src/presenter.rs and sys/src/libstd_r9/examples/r9-infer/src/{backend.rs,model.rs,pipeline.rs} — userland presentation and compute seams.
8. .planning/PROJECT.md and UNSAFE-AUDIT.md — approval, safety, and verification rules.

## Non-negotiable requirements

- Keep these paths separate:

  Mali rendering -> VOP2 presentation -> HDMI/DP output
  RKNN compute   -> model/tensor execution only

- The NPU is compute-only. It must never expose or implement drawing, rendering, presentation, scanout, blit, `bind-gpu`, `mode`, `edid`, `damage`, or rio presenter integration.
- Do not emulate Venus capsets or VirtIO packets for Mali or NPU.
- Do not reuse V3D BCL/RCL/QPU as a Mali command stream.
- Do not use proprietary `libmali` or `librknnrt` without an explicit owner/license decision.
- Panthor requires `arm/mali/arch10.8/mali_csffw.bin`. Pin its hash and include the Arm EULA.
- Prefer Rocket for the initial NPU implementation unless its operator/model coverage is insufficient; stop and request an owner decision before choosing the proprietary RKNN runtime.
- Preserve SimpleFB as the default fallback until every accelerated gate passes.
- Do not require HDMI 2.1 FRL or 8K60. Current native HDMI is TMDS.
- Start with linear XRGB8888. AFBC is allowed only after linear render/present is stable and producer/plane modifiers match.
- Use a software cursor initially; VOP2 has no legacy DRM cursor plane.
- Do not claim hardware success from host mocks. Physical Orange Pi evidence is required for final completion.
- Do not push without explicit owner approval. Show required `port/src` diffs at owner stops.
- Use atomic commits with no AI attribution.

## Execution model

Use separate worktrees for concurrent work and maximize safe parallelism. Never let two agents edit the same file in the same worktree. Assign one integration owner for each shared file, especially:

- port/src/devgpu.rs
- aarch64/src/platform/orangepi5pro/board.rs
- aarch64/src/platform/orangepi5pro/drivers.rs
- nix/lib/hardware.nix and nix/modules/r9/hardware.nix
- sys/src/libstd_r9/examples/r9-infer/src/*

Start each phase with a committed RED test and a small end-to-end tracer before expanding. Run relevant host tests twice from clean worktrees. Integrate and verify each phase before starting dependent phases.

## Phase plan

### P0 — Scaffolding and firmware

1. Add a capability-tagged accelerator registry and independent feature flags for Mali, VOP2, native HDMI, secondary DP/LT8711UXD, and RKNN. Keep them disabled by default until proven.
2. Package the CSF firmware with a pinned hash and Arm EULA.
3. Add `#G/mali` and `#G/npu` namespace scaffolding and negative NPU isolation tests.
4. Map FDT nodes, clocks, resets, power domains, IOMMUs, and IRQs without enabling the hardware.
5. Prove SimpleFB still boots and every new feature can be enabled independently.

Parallelize: registry/features, firmware packaging, FDT inventory, namespace/isolation tests, and documentation.

### P1 — Native HDMI CPU scanout

1. Parse EDID and select 1920x1080@60.
2. Implement VOP2 clocks, resets, timing, and a linear XRGB8888 primary plane.
3. Implement native HDMI QP/HDPTX, DDC, HPD debounce, and link validation.
4. Use a software cursor.
5. Implement vblank interrupts and atomic page flips with double buffering.
6. Preserve SimpleFB fallback.

Tracer: repeated 1080p60 atomic flips with correct vblank sequence/timestamps, no tearing, and no buffer reuse before release. Do not initialize Mali for this phase.

### P2 — Mali CSF and native rendering

After P1 is integrated and green:

1. Load and validate CSF firmware and initialize Mali power/clocks/resets.
2. Implement GPU MMU address spaces and lifetime-managed BOs.
3. Implement command-stream groups, queues, ring submission, doorbells, and timeline synchronization.
4. Give each open context owner-checked BO/job/fence state.
5. Add Valhall shader/pipeline support and a GPUI `MaliPresenter` behind `ScenePresenter`.
6. Add GPU fault, timeout, reset, and context-recreation behavior.

Tracer: Mali renders atlas text, clipping, and blending while V3D and Venus remain unchanged. Missing/mismatched CSF fails cleanly and preserves SimpleFB.

### P3 — Full render/present and rio composition

After P1 and P2 are integrated and green:

1. Share buffers through dma-buf-style ownership and per-device mappings, not raw GPU virtual addresses.
2. Start with linear XRGB8888; defer AFBC until its exact producer/plane modifier is proven.
3. Pass GPU completion into atomic page flips and honor release/out fences before reusing buffers.
4. Use double or triple buffering and explicit CPU/device cache synchronization.
5. Implement full rio scenes: occlusion, sweep, resize, damage coalescing, and cursor behavior.
6. Retain a CPU-rendered recovery path for GPU reset or initialization failure.

Tracer: sustained textured rio composition with occlusion, sweep, resize, and damage updates, with no tearing, stale buffers, or CPU-readback cache errors.

### P4 — Secondary HDMI and recovery hardening

After P3 is integrated and green:

1. Hold LT8711UXD power enabled from boot.
2. Configure two DP lanes and implement AUX/DPCD link training.
3. Implement EDID, HPD, and re-probe behavior.
4. Validate dual-output operation and independent modes.
5. Add hotplug, DPMS, suspend/resume, PHY-lock timeout, and safe-mode recovery.
6. Test GPU reset independently of display recovery.

Tracer: secondary DP training, EDID, HPD, and dual-output operation, including unplug/replug and fallback. Do not claim FRL or 8K support.

### P5 — Compute-only NPU backend

P5 may proceed in parallel with P1–P4 after P0, using a separate worktree and integration owner.

1. Use Rocket unless the owner explicitly selects the proprietary RKNN stack after license review.
2. Implement NPU power/clock/reset, buffer mapping, and bounded job submission.
3. Add per-context model/tensor/fence ownership and last-close cleanup.
4. Add an `RknnBackend` behind `ComputeBackend`, with NEON fallback.
5. Prefer persistent model/tensor residency and graph- or stage-level submission over per-row jobs.
6. Prove no display API or presenter integration exists.

Tracer: a supported model completes inference with bounded tensor ownership and no display side effects. Cross-context tensor access and all drawing/render/present requests fail.

## Verification protocol

For every phase:

1. Commit RED tests first.
2. Implement the tracer.
3. Expand to the phase’s complete positive and negative test matrix.
4. Run relevant host tests twice from clean worktrees.
5. Run, as applicable:

   nix develop -c cargo xtask check
   nix develop -c cargo xtask clippy
   nix develop -c cargo xtask test
   nix develop -c cargo xtask test-9p
   nix develop -c cargo xtask test-user
   git diff --check

6. Run affected standalone crate tests for `drivers`, `port`, `r9-gpui`, and `r9-infer`.
7. Run the Orange Pi build with each relevant feature independently enabled and with all new features disabled. Check that unwanted drivers are absent from the ELF.
8. Document new unsafe sites in UNSAFE-AUDIT.md and update HowItWorks.md when behavior lands.
9. Record physical Orange Pi evidence separately from host mocks, including monitor model/EDID, mode, kernel config, firmware hash, and test outcome.
10. Obtain required owner approval for `port/src` changes before integration. Do not push without explicit approval.

## Completion evidence

Do not declare completion until all of these are demonstrated:

- NPU has no drawing/render/present API and cannot register a presenter.
- Native HDMI runs 1080p60 and supported 1440p/4K modes without an 8K requirement.
- Mali renders textured GPUI/rio scenes with clipping, blending, occlusion, sweep, and resize.
- Atomic flips show no tearing and no buffer reuse before release.
- CPU-readback tests expose no cache/mapping errors under memory pressure.
- Hotplug, EDID changes, DPMS, and suspend/resume work.
- GPU reset and display recovery work independently, with SimpleFB fallback.
- Secondary HDMI completes DP training, EDID, HPD, and dual-output operation.
- NPU inference works with bounded tensor ownership and no display side effects.
- CSF hash/license are present, and no unreviewed proprietary `libmali` or `librknnrt` is redistributed.

Return a final report containing:

- Phase/task status and commit IDs.
- Files changed and integration conflicts resolved.
- Tests run and results, including two clean-worktree passes.
- Physical hardware evidence and monitor/EDID details.
- Owner approvals received.
- Any remaining venue-only or hardware-pending work.

## Start now

Inspect the current tree, create the worktree/file-ownership matrix, and dispatch the independent P0 workstreams in parallel: registry/features, firmware packaging, FDT inventory, namespace/isolation tests, and documentation. Then execute P1–P5 with the stated dependencies and verification gates.
