# Linux agent handoff prompt

Give the Linux agent a checkout containing this directory and provide the following prompt by reference. The implementation contract is [`PLAN.md`](PLAN.md).

---

Read `docs/orangepi-rv2-storage-installer/PLAN.md` and execute the Orange Pi RV2 boot and multi-disk installer work on this Linux host. Treat the plan as the source of intent, phase ordering, safety rules, and acceptance criteria. Also read `docs/bare-metal-targets-orangepi5-rv2.md`, `docs/r9-inst-cmd-design.md`, `docs/installer/README.md`, and `docs/installer/destructive-reset.md` before editing.

The physical RV2 is available. Start with microSD only, a 5 V / 5 A supply, and the 3.3 V UART at 115200 8N1. NVMe devices are not attached initially. Use only sacrificial media for destructive tests and preserve a known-good vendor SD.

Begin by inspecting repository status and revisions. Work in appropriately named feature branches/worktrees, preserve unrelated user changes, and re-ground every path, command, option, and test against the checkout. Record drift in `docs/orangepi-rv2-storage-installer/EXECUTION.md`. Do not silently narrow the scope or substitute a QEMU-only result for RV2 hardware evidence.

Follow the plan's phases and checkpoints:

1. A0: baseline and vendor-boot/FDT evidence; establish safe read-only storage probing.
2. A1: minimal RV2 platform, XScale UART, FDT RAM/reserved-memory handling, and serial boot.
3. A2: K1 SDHCI and stable `#S` SD access.
4. A3: RISC-V userland, Nix/image support, and a real SD installer boot.
5. B1/B2/B3, in parallel where dependencies allow: authoritative reviewed `InstallPlan`, safe same-SD apply, RAM-derived working swap, then simple independent multi-disk roles.
6. A4: K1 PCIe/NVMe only after the read-only probe and DMA requirements are satisfied.
7. C: real mirror/stripe runtime and recovery semantics before exposing those installer controls.
8. D: documentation and repeated host/hardware acceptance evidence.

Non-negotiable safety and behavior invariants:

- The current RISC-V NVMe verification writes LBA 0. Do not run it against any populated device; replace it with a read-only probe before NVMe work.
- Do not use the current factory wipe for same-SD installation. Preserve actual firmware, MBR/GPT, FAT, and `gen-0000` extents with board-specific reserved maps.
- Do not flash images for another board or rewrite SPI NOR during initial bring-up.
- Do not erase physical RV2 media without the owner's explicit approval for that exact device and test. Record model/serial/capacity immediately before mutation.
- Unselected disks must remain untouched, and the reviewed plan must be exactly the plan applied.
- Fossil has no required capacity ratio to Venti. Index sizing is editable policy with exact store association.
- Probe real RAM; suggest `min(RAM/2, 8 GiB)` swap and actually attach/test the selected raw partition.
- Multiple configured Venti paths are not aggregation. Until real runtime support exists, reject unsupported extra devices rather than using only the first.
- Mirror/stripe require real block-device, failure, boot, and recovery semantics; installer-only partitioning does not qualify.
- No silent fallback to x86_64, QEMU `virt`, 4 GiB RAM, or DMA above a device's reachable window.
- Do not weaken tests or safety assertions to obtain a pass. Establish a control for apparently pre-existing failures.

Use small, reviewable commits as phases reach green. Run affected tests and clippy, Nix/Rust parity, repository checks, RISC-V builds, and applicable hardware gates twice consecutively. Keep raw logs/captures under the normal untracked evidence area, such as `target/gates/orangepi-rv2/`. Record exact revisions, commands, hardware configurations, results, and limitations in `EXECUTION.md`, clearly separating host, QEMU, and physical RV2 evidence.

Do not add Claude/AI attribution or generated-by trailers to commits. Do not push, merge to `main`, or alter unrelated milestone/tracker state without the owner's explicit approval.

At each hardware checkpoint, report the observed serial/storage evidence before proceeding to a more destructive or complex phase. When complete, report commits, files changed, final architecture/configuration contracts, test and hardware results, same-SD recovery evidence, multi-disk results, and every remaining limitation.

If blocked, stop at a clean non-destructive checkpoint, record the blocker and exact reproduction in `EXECUTION.md`, and ask for a decision rather than substituting a smaller feature or taking a destructive shortcut.
