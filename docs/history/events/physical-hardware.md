# Physical hardware: Orange Pi drivers, RV2 installer, native inference, and PowerVR planning

> **Status:** Partial; portable host cores and QEMU controls exist, but no physical Orange Pi acceptance gate is complete. PowerVR is planning only.
> **Planning and execution:** 2026-12-23 to 2026-12-24; active physical efforts remain outside the baseline integration.
> **Milestone boundary:** composable accelerator scaffolding, RV2 platform/installer foundation, and initial native-inference contracts.
> **Verified against:** the Orange Pi GPU/display/NPU and native-inference verification ledgers and the RV2 storage-installer execution record; no physical-hardware success is claimed.

## Driving plan and event boundary

The hardware program moved from virtual devices to composable real-board support: default-off accelerator features, read-only FDT inventory, pinned firmware, native display/NPU paths, and a RISC-V RV2 installer. The safety rules are explicit: no destructive probing, preserve firmware and reserved extents, enforce low-2-GiB DMA where required, and never substitute QEMU for physical acceptance.

## Execution and actual outcome

- Added capability-tagged accelerator registry and six default-off driver flags for Mali, VOP2, Rockchip HDMI/DP, LT8711UXD, and RKNN. All-off builds retain SimpleFB and omit accelerator code.
- Packaged pinned Mali CSF firmware and Arm EULA, read FDT accelerator inventory without MMIO, and added owner-approved `#G/mali` and compute-only `#G/npu` scaffolding with negative isolation tests.
- Implemented host-tested EDID/VOP2/HDMI, Mali CSF/MMU/shader, dma-buf/present, rio composition, secondary DP/LT8711UXD, Rocket NPU, and `RknnBackend`. Two clean worktrees each ran 2,957 tests with zero failures.
- Added the initial native-inference contracts: mapped-tensor submission enforcement, cumulative loading, logical-to-IOVA linking, and a board-only installer for one canonical SmolLM3 GGUF with exact size/SHA metadata and no host download.
- Added the RV2 platform: XScale UART/FDT/PLIC/memory map, low-2-GiB DMA policy, read-only SD/`#S`, RISC-V libstd target/PAL/syscalls, paqfs images, and canonical `riscv64` naming through Nix/pkgstore/rebuild.
- Replaced the RISC-V NVMe LBA-0 write probe with a read-only probe and left NVMe disabled for initial RV2 bring-up.
- Built RV2 firmware/DTB and deterministic GPT/FAT SD images twice with identical hashes, verified extents, FAT fsck, and no physical writes. QEMU `virt` controls reached rhello, thread tests, installer TUI/input, writable `/tmp`, and dry-run staging.
- Recorded remaining gaps honestly: no RV2 serial/SD boot, no installer apply/reboot/recovery, unsupported service closure, no physical NPU inference, and no PowerVR implementation.

The physical evidence columns remain pending even where host coverage is large. In particular, `cargo xtask build --arch riscv64 --config orangepi_rv2` and deterministic SD-image generation are build/package evidence, not proof that the board boots them.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Driver cores, feature matrix, NPU/inference tests, RV2 platform tests, firmware/image validation | Host mocks execute CPU reference kernels, not physical NPU/display work. |
| QEMU aarch64 | Orange Pi cross-builds and existing full-scene controls | No physical Orange Pi 5 Pro gate. |
| QEMU RISC-V `virt` | Legacy smoke, rhello, thread tests, installer TUI/input, writable staging, dry-run | `virt` is not RV2; no SD, `#S`, apply, reboot, or recovery proof. |
| Minimega | None | No multi-board or fleet evidence. |
| Physical | No successful row | No Orange Pi 5 Pro, RV2, monitor/EDID, firmware-on-silicon, NPU, or PowerVR result. |
| Integration | Host-integrated default-off cores and RV2 branch work | Active external-host efforts must be rebased/merged independently before becoming baseline claims. |

The RV2 execution record preserves a pre-existing r9-rebuild fixture failure and its control, the transition between Linux and macOS venues, and the unsupported-service warnings from dry-run staging. It also records that the firmware extent manifest still needs the vendor-board boot/FDT/UART capture before any physical boot claim.

## Deferrals and superseding decisions

- Five Orange Pi physical gates remain open: native HDMI, Mali CSF/render, dma-buf/rio composition, secondary DP, and RKNN inference. AFBC is deferred.
- Physical RV2 checks remain blocked by the unavailable board, UART, and sacrificial SD: no vendor boot/FDT/UART capture, serial kernel boot, SDHCI/`#S` validation, installer/userland boot, or simple multi-disk role assignment has run on hardware. Full installer apply, service selection, reboot, and gen-0000 recovery are not claimed.
- The remaining native SmolLM3 stages remain pending: CPU generation, physical FP16 matmul/projections, graph/prefill, full hybrid, memory residency, and optimization.
- PowerVR BXE-2-32 has a research/implementation contract only: no firmware execution, shader job, native triangle, GPUI pipeline, or physical acceptance. Venus packets are not a PowerVR backend.
- Raspberry Pi physical gates were outside this hardware program's scope and require separate owner authorization; existing Pi 4B image and installer support is a separate workstream.

## Current documentation

- [Hardware platforms and composable drivers](../../architecture/hardware.md)
- [Virtualization and distributed inference](../../architecture/virtualization-and-inference.md)
- [Packages, installation, and recovery](../../configuration/packages-and-installation.md)
- [Bare-metal target reference](../../bare-metal-targets-orangepi5-rv2.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Orange Pi GPU/display/NPU verification](../../orangepi5pro-gpu-npu/VERIFICATION.md)
- [Orange Pi status](../../orangepi5pro-gpu-npu/STATUS.md)
- [Native LLM verification](../../orangepi5pro-native-llm/VERIFICATION.md)
- [RV2 storage-installer execution record](../../orangepi-rv2-storage-installer/EXECUTION.md)
- [PowerVR implementation handoff](../../orangepi-rv2-powervr/HANDOFF.md)
- [Composable driver plan](../../composable-hardware-drivers-plan.md)
