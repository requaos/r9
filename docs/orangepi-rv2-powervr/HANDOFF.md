# Orange Pi RV2 PowerVR implementation handoff prompt

Give the executing agent a checkout containing this directory and provide the following prompt by reference. The research contract is [`REFERENCES.md`](REFERENCES.md), and the implementation contract is [`PLAN.md`](PLAN.md).

---

Read `docs/orangepi-rv2-powervr/REFERENCES.md` and `docs/orangepi-rv2-powervr/PLAN.md`, then implement the native Orange Pi RV2 PowerVR `#G` backend on this Linux host. Treat those documents as the source of hardware identity, pinned inputs, architecture, phase ordering, and acceptance criteria. Also read `docs/orangepi-rv2-storage-installer/PLAN.md` for the RV2 platform dependencies and the current r9 `#G`/Virtio-Venus implementation before editing.

The target is specifically the SpacemiT K1's **PowerVR BXE-2-32, BVNC `36.29.52.182`**, not BXE-4-32, BXM-4-64, or a generic Rogue device. The firmware processor is MIPS/microMIPS even though the host is RISC-V.

Begin by inspecting repository status and current revisions. Work in appropriately named feature branches/worktrees, preserve unrelated user changes, and re-ground every path, command, option, and test against the checkout. Record drift and exact reference revisions in `docs/orangepi-rv2-powervr/EXECUTION.md`. Do not silently narrow the scope or substitute drm-shim, QEMU, or another board for RV2 hardware evidence.

Use the pinned manufacturer firmware and verify it before use:

```text
URL:    https://gitlab.freedesktop.org/imagination/linux-firmware/-/raw/8a58f81883f7be458daa34e418cc4079f995b279/powervr/rogue_36.29.52.182_v1.fw
size:   126976 bytes
sha256: 1ca06dd4c721751b45ab023ce35790d5245c4fed0d636dd03b973d1fea478e30
md5:    9caf157ef3e190be5948d1f7c7d34464
fw:     info v3, BVNC 0x0024001D003400B6, v1.1 build 6976702, MIPS sections
```

Do not substitute the proprietary DDK's `rgx.fw.*` image. Do not commit the firmware binary until its redistribution terms and provenance are documented and `THIRD_PARTY_LICENSES.md` is updated. Use a pinned external fetch in the meantime.

Follow the implementation phases rather than starting with a full desktop or Vulkan driver:

1. Reproduce and pin the Linux `drm/imagination` + Mesa `pvr` reference oracle, including drm-shim and versioned command/shader artifacts.
2. Build the firmware inspector and reproducible packaging.
3. Complete the prerequisite RV2 serial platform work, then implement safe APMU power/clock/reset, MMIO, IRQ, DMA translation, and BVNC identification.
4. Implement public FWIF structures, firmware loading/ready handshake, trace, KCCB/FWCCB, power, and recovery foundations.
5. Implement MMU, blobs, contexts, and fences.
6. Prove transfer and deterministic compute jobs with exact output and trace.
7. Build the offline PCO/PDSC shader and CSBGEN-derived control-stream toolchain.
8. Implement HWRT/free lists and paired geometry/fragment jobs, starting with one simple RGBA8 triangle and then multi-frame/partial-render cases.
9. Implement `PowerVrDevice`/`PowerVrPresenter` following the existing V3D `ScenePresenter` split and `#G/pvr` namespace; refactor packed scene data and build the actual GPUI pipelines and atlas upload path while preserving existing Venus platforms.
10. Run a native triangle and representative GPUI scenes, initially presenting through the existing simplefb/CPU-visible path and then native double buffering/flip.
11. Prove runtime PM, controlled HWR, and clean subsequent rendering. Treat unmodified GFX-05 compatibility as a separate userland `protocol.rs` translation milestone, not as a prerequisite for the native renderer.

Non-negotiable invariants:

- The BXE-2-32 does not consume Virtio Venus packets. Do not put a Venus host or Vulkan parser in the kernel and do not label the native backend `capset=venus`.
- Follow the existing native V3D `ScenePresenter` model, not the VirtIO `GpuBackend` controlq abstraction. Keep `r9-venus` and its `protocol.rs` transport separate.
- The current GPUI Venus sketch is incomplete: it has no embedded GPUI shaders or pipeline creation and emits no atlas uploads. Build the real native pipelines and atlas path rather than claiming to translate an already-working renderer.
- Use backend-tagged surface handles and do not advertise Venus `state.bin` migration for PowerVR.
- Preserve existing Virtio Venus behavior on x86_64 and aarch64.
- Use the public mainline FWIF/Mesa contract, not the closed DDK/uAPI.
- Do not read GPU MMIO while the power island is off. Start near 819.2 MHz and do not experiment with overclocking.
- Do not use flat physical-memory or high-DMA assumptions for K1. Validate address translation and cache maintenance before jobs, and size pools for firmware, framebuffers, HWRT, and the mono/RGBA atlases rather than retaining the generic 4 MiB pool.
- Complete the required file/mapping syscall and SimpleFB/display prerequisites before attempting GPUI; a serial smoke boot is not enough.
- Require both correct output and firmware/kernel trace for every hardware checkpoint. A zero exit code alone is not evidence of executed work.
- Do not silently discard unsupported operations or report successful fences for failed jobs.
- Keep the first renderer narrow: offscreen, one cluster, RGBA8, no depth/MSAA/layers/TFBC/ASTC/overlap, then expand only as tests require.
- Do not port Mesa/LLVM/NIR into the guest for the first renderer; use versioned offline PCO/PDSC artifacts.
- Keep NoBlobs clean-room firmware as a separate later experiment, respecting its provenance and licenses. It is not the baseline and does not supply the initial geometry/fragment solution.
- Do not weaken tests or safety checks to obtain a pass. Establish a control for apparently pre-existing failures.

Use small, reviewable commits as phases reach green. Run affected host tests and clippy, existing Venus regressions, RISC-V builds, and applicable physical RV2 checks twice consecutively. Keep raw logs, traces, command dumps, and readback images under an untracked evidence area such as `target/gates/orangepi-rv2-powervr/`. Record exact revisions, commands, hardware configuration, results, and limitations in `EXECUTION.md`.

Do not add Claude/AI attribution or generated-by trailers to commits. Do not push, merge to `main`, or alter unrelated milestone/tracker state without the owner's explicit approval. Do not erase physical media or perform other destructive board operations without the owner's approval for that exact test.

At each hardware checkpoint, report the observed BVNC/firmware/trace/output evidence before proceeding. When complete, report commits, files changed, final backend contract, supported operations and limitations, host and hardware results, firmware provenance, existing-Venus regression results, and every remaining experimental issue.

If blocked, stop at a clean non-destructive checkpoint, record the blocker and exact reproduction in `EXECUTION.md`, and ask for a decision rather than substituting another GPU, hiding a discarded job, or taking an unsafe MMIO/DMA shortcut.
