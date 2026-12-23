# Orange Pi RV2 boot and multi-disk installer plan

- **Status:** implementation plan from code investigation; no implementation has started
- **Written:** 2026-12-23
- **Baseline when written:** `main` at `82fdc5d4`
- **Execution target:** Linux agent host with the Orange Pi RV2, sacrificial microSD media, and serial console
- **Initial hardware configuration:** RV2 with microSD only; NVMe devices are optional and added only after the non-destructive storage path is ready
- **Handoff:** [`HANDOFF.md`](HANDOFF.md)

## 1. Goal

Deliver a bootable Orange Pi RV2 r9 installer and a reviewed storage workflow that supports:

1. Booting the installer from microSD with no NVMe installed.
2. Installing back onto that same microSD while preserving a working firmware and `gen-0000` recovery path.
3. Detecting any number of NVMe devices and allowing the operator to select any subset for installation.
4. Independently assigning the r9 boot partition, NVRAM, Fossil data/index, Venti arenas/index, and optional swap to disks.
5. Early, editable size suggestions based on actual format requirements, staged installation content, and probed RAM.
6. Single-device Venti first, followed by real mirrored and striped Venti layouts with explicit runtime, failure, and recovery semantics.
7. Applying exactly the reviewed per-disk plan, with unselected disks untouched and all validation completed before destructive work.

The work has two separable but dependent halves:

- **RV2 bring-up:** platform, firmware/DTB, UART, RAM, SDHCI, RISC-V userland, image packaging, then K1 PCIe/NVMe.
- **Installer/storage:** safe single-disk apply, same-SD installation, RAM/swap integration, multi-disk role assignment, then aggregate mirror/stripe runtime and UI.

Host-side installer correctness may proceed in parallel with early RV2 bring-up, but hardware acceptance claims require the corresponding RV2 stages to be complete.

## 2. Immediate safety rules

These are requirements, not optional guidelines.

1. **Do not run the current RISC-V NVMe verification against a populated disk.** It writes and flushes a test pattern to LBA 0 (`riscv64/src/platform/virt/nvme.rs:181-199`). Replace it with a read-only probe before any NVMe bring-up.
2. **Do not advertise or test same-SD installation with the current factory wipe.** It preserves a newly planned `9fat` range rather than the installer card's actual MBR/FAT extents and can destroy the boot card.
3. **Do not flash Raspberry Pi or Orange Pi 5 Pro images to the RV2.** There is no RV2 r9 image target in the baseline.
4. **Do not expose multi-arena, mirror, or stripe controls as though they work today.** Generation currently passes only the first arena and first index to `ventisrv`.
5. **Use only sacrificial media for destructive tests.** Record device model/serial/capacity and require explicit owner approval before erasing physical RV2 media. Host-side block-device mocks must cover the destructive matrix first.
6. Keep a known-good vendor SD and a separate r9 recovery SD wherever possible. Do not rewrite SPI NOR during initial bring-up.
7. Use a 5 V / 5 A supply and the 3.3 V debug UART at 115200 8N1. Do not connect RS-232 voltage levels to the UART.

## 3. Investigation findings that drive the plan

### 3.1 Current installer is single-disk and preview/apply diverges

The wizard stores one `selected_disk_idx`; every generated role path uses that disk (`sys/src/libstd_r9/examples/inst/src/wizard.rs:804-819`, `:2199-2206`, `:2247-2251`, `:2511-2533`). GUI selection only changes that index (`inst/src/gui.rs:1467-1476`).

Factory reset accepts one optional `--disk`, recomputes a layout, wipes it, writes a Plan 9 table, and formats it (`inst/src/lib.rs:497-596`, `r9-rebuild/src/factory.rs:709-779`). It does not consume the reviewed `boot.disks.devices` geometry as the authoritative plan and calls `plan_disk_layout(total, want_venti, true)`, forcing Fossil even for a Venti-only preview (`r9-rebuild/src/factory.rs:622-631`).

The new apply path must consume one validated `InstallPlan` and its exact per-disk allocations. It must not silently recompute a different layout after confirmation.

### 3.2 Current planner values are policy, not format dependencies

The wizard and apply planner duplicate this algorithm (`inst/src/wizard.rs:290-335`, `r9-rebuild/src/partition.rs:62-113`):

| Role | Current policy |
|---|---|
| Alignment | 8 KiB; first allocation starts at byte 8192 |
| `9fat` | 128 MiB |
| `r9nvram` | 4 MiB |
| `swap` | Fixed 2 GiB when disk is at least 8 GiB |
| Combined `arenas0` | 65% of remaining space |
| Combined `isect0` | 6% of requested arenas, minimum 64 MiB |
| Combined `fossil` | Remainder |
| Venti-only `isect0` | 6% of remaining space, without the 64 MiB floor |
| Venti-only `arenas0` | Remainder |

Allocations are truncated sequentially when space runs out. That is not acceptable in the new review flow: every required role and minimum must be validated before mutation, with no silent truncation.

### 3.3 Same-SD installation is currently unsafe

The installer has no boot-media identity and defaults to the first disk. A stock Pi SD normally exposes `/dev/sdF0`, while the raw whole-disk file is `/dev/sdF0/data`; the stock MBR also lacks the planned `r9nvram` alias. These mismatches are expected to make stock apply fail during read-only preflight, but they are defects, not a safety mechanism.

If bypassed, the current wipe:

- Preserves only the new planner's `9fat` byte range.
- Zeros before and after that range, including the MBR.
- Can wipe the tail of the actual FAT because the Pi FAT starts at 1 MiB while the planned `9fat` starts at 8 KiB.

Evidence: `r9-rebuild/src/partition.rs:215-234`, `:402-425`; actual SD layout in `xtask/src/flash.rs:173-176`, `:236-249`.

RV2 adds K1-specific FSBL/OpenSBI/U-Boot regions, so a generic 8 KiB offset is not a valid firmware-preservation policy.

### 3.4 RAM is not probed and swap is not activated

`HardwareInventory.total_ram_mib` defaults to 4096 and the real probe never updates it (`inst/src/wizard.rs:194-207`, `:341-405`). Current swap size depends only on disk capacity.

The factory formatter explicitly does not format swap (`r9-rebuild/src/partition.rs:320-323`), and boot currently writes only `start` to `#c/swap` rather than attaching the generated `boot.swap.partition` (`examples/boot/src/lib.rs:479-482`). The plan must implement both sizing and actual attachment, then prove swapping works.

### 3.5 Multiple configured arenas/indexes are not aggregated

Nix accepts arena/index lists and generation emits every entry into `venti.cfg`, but only `.first()` of each is passed to `ventisrv` (`r9-rebuild/src/generation.rs:257-274`). `ventisrv` accepts one `--dev` and one optional `--index` (`ventisrv/src/main.rs:44-78`). Fossil likewise accepts one data device and one optional index.

Independent devices do work when hand-configured. Aggregation, failover, mirror, and stripe do not. Until implemented, validation must reject unsupported multiplicity rather than silently ignoring devices.

### 3.6 RV2 is not yet a bootable r9 target

The baseline has portable K1 driver cores and board defaults, but:

- `riscv64/src/platform/mod.rs:1-9` has only `nezha` and `virt`.
- There is no RV2 platform, kernel config, DTB, or profile.
- The active `virt` console recognizes `ns16550a`, not the K1 XScale UART, and unwraps discovery (`riscv64/src/platform/virt/devcons.rs:13-20`).
- The RISC-V main routine runs smoke checks and shuts down (`riscv64/src/main.rs:268-323`).
- SDHCI is not wired to K1 or `#S`.
- PCIe discovery is QEMU ECAM glue, not K1 power/PHY/link setup.
- Low-2 GiB DMA failure can fall back above 2 GiB, which is unsafe for affected K1 buses.
- `system.arch` rejects `riscv64` (`nix/modules/r9-node-options.nix:173-176`).
- `r9Image` accepts only aarch64/x86_64 (`nix/launch/image.nix:64-80`).
- RISC-V userland target/linker files and installer image packaging are absent.

The hardware document's RV2 platform section is a bring-up roadmap, not evidence of an r9 boot (`docs/bare-metal-targets-orangepi5-rv2.md:146-160`).

## 4. Storage sizing contract

### 4.1 Fossil and Venti have no capacity ratio

Do not require or suggest a fixed Fossil-to-Venti ratio.

R9 Fossil uses the Venti store format on its own device. Both Fossil and Venti data partitions have the structural minimum:

```text
65,536 + 64 × (65,536 + 1,024)
= 4,325,376 bytes
= 4.125 MiB
```

This comes from the 64 KiB header region plus 64 super-blocks and tag slabs (`venti/src/format.rs:16-33`, `:64-98`). It is a format minimum, not a viable general installation size.

Fossil sizing must account for:

- The selected package/source closure and initial root.
- Format and metadata overhead.
- Live-tree growth and the largest intended working set.
- Retained snapshot roots.
- Append-only historical/garbage blocks until GC completes.

The installer should show:

1. **Format minimum** — 4.125 MiB.
2. **Estimated install minimum** — staged content plus measured format/metadata overhead, validated by an actual trial format where practical.
3. **Recommended size** — install minimum plus an explicit editable snapshot/write-headroom policy.

The recommendation must not be described as a function of Venti capacity.

### 4.2 Venti index sizing is a suggestion with exact association

An `R9VIDX01` index uses 4 KiB buckets and 85 entries per bucket. Its size must be a multiple of 4 KiB. The mathematical format minimum is 8 KiB; the current apply policy requires 32 KiB (`venti/src/disk_index.rs:274-358`, `r9-rebuild/src/partition.rs:361-399`).

The index header records the associated store's exact block count, and open rejects a mismatch. Therefore:

- Format each index for its own associated logical store, not from an unrelated disk's arena total.
- Do not sum several independent arena devices and use that total for one index unless those devices are first represented as one supported logical store.
- Display estimated entry capacity and overflow headroom in the review UI.

Retain the current combined-layout heuristic as an editable suggestion:

```text
suggestedIndex = max(64 MiB, 6% of logicalArenaBytes)
```

Label this as policy, not a format invariant. The classic Venti 5% recommendation and 2–10% guidance are background only; R9's `R9VIDX01` implementation is authoritative.

### 4.3 Swap bounds and suggested size

Hard implementation constraints:

- Raw trusted `#S` partition opened `ORDWR`.
- Minimum one 4 KiB block.
- One attached block swap device at a time.
- Slot count capped at `u32::MAX` (approximately 16 TiB usable).
- Generation metadata is eight bytes per 4 KiB slot, about 0.2% of partition size, excluding other structures.

Evidence: `port/src/devsd.rs:1014-1036`, `port/src/swap_blk.rs:258-279`.

There is no required swap-to-RAM ratio. Implement the existing documented r9 recommendation:

```text
suggestedSwap = min(detectedManagedRAM / 2, 8 GiB)
```

This appears in `docs/r9-inst-cmd-design.md:196-201` but is not implemented in the baseline.

Examples:

| Probed RAM | Suggested swap |
|---:|---:|
| 2 GiB | 1 GiB |
| 4 GiB | 2 GiB |
| 8 GiB | 4 GiB |
| 16 GiB or more | 8 GiB |

The value is editable. On constrained media, reduce or disable swap with a visible warning rather than stealing space required for selected services. Do not silently substitute the current fixed 2 GiB or a fabricated 4 GiB RAM inventory.

Probe physical and managed RAM from the RV2 FDT/kernel memory inventory and expose it to the installer. Cross-check with `#c/swap` or its namespace equivalent when available. If probing fails, mark the value unknown and block automatic sizing rather than claiming a measured default.

The kernel's compressed-RAM tier defaults are separate from disk sizing: 256 MiB through 4 GiB RAM, 1 GiB through 32 GiB, and 4 GiB above that (`port/src/swap.rs:205-216`).

### 4.4 Mirror and stripe capacity rules

When aggregate runtime lands:

- **Mirror:** usable bytes are the smallest member's bytes. Equal-size members are the default; unequal tail space may remain unallocated or be assigned to another non-redundant role only with a clear warning.
- **Stripe:** usable bytes are `memberCount × smallestMemberBytes`. Equal-size members are the default.
- Mirror requires at least two members; stripe requires at least two members.
- Stripe has no redundancy and must carry an explicit warning that one member failure can lose the logical store.
- Mirror requires documented initialization, failure, replacement, resync, and boot behavior. Do not imply automatic resync or full RAID management if the implementation does not provide it.

Mirroring only an index is not meaningful data protection because indexes can be rebuilt. The UI must state whether the layout applies to arenas, indexes, or both, and must not imply that mirrored Venti also protects an unmirrored Fossil write buffer.

## 5. Installer model and user experience

### 5.1 One authoritative `InstallPlan`

Replace the single selected-disk model with a shared plan conceptually containing:

```text
InstallPlan
  targetDisks: stable identities and per-disk partition allocations
  boot: r9 boot partition plus firmware/recovery policy
  nvram: partition assignment
  fossil: optional data partition plus optional associated index
  venti: optional logical store, arena assignment(s), index assignment(s), layout
  swap: optional partition and suggested/actual size
  recovery: preserved installer/gen-0000 assets and exact extents
```

Use stable disk identity available from controller/slot plus model/serial/capacity. Verify identity again immediately before mutation. Do not rely solely on enumeration order.

The same validated plan must drive:

- GUI/TUI review.
- Generated `hardware.nix` and `configuration.nix`.
- Package/capacity staging.
- Factory-reset arguments or a structured plan artifact.
- Per-disk wipe/table/format operations.
- Runtime unit arguments and boot configuration.

Avoid a second hand-written serialization if an existing canonical Nix/spec representation can carry the plan losslessly. If a new artifact is required, give it a versioned strict codec and round-trip tests.

### 5.2 Role rules

- Any subset of probed disks may be selected; unselected disks are never modified.
- Exactly one active r9 boot partition is required for a local installation.
- Exactly one NVRAM role is required unless explicitly using the existing RAM-ephemeral mode.
- Fossil data is optional only when the selected service topology does not require local Fossil.
- Fossil index, when present, is associated with Fossil's own store block count.
- Venti arenas/data and Venti index are separate roles.
- Swap is optional, at most one block device, and must actually be attached by the installed boot path.
- Initially, only one effective Venti data device and one index are accepted. Mirror/stripe become selectable only after their runtime is implemented and validated.
- Every selected role must fit without truncation before the final confirmation is enabled.

### 5.3 Default layouts

**MicroSD only:**

- Preserve board firmware and `gen-0000` recovery.
- Place r9 boot, NVRAM, Fossil, optional swap, and optional Venti index/arenas on the SD.
- Allow Fossil-only installation with an explicit remote/mesh Venti trust configuration.
- Require a distinct confirmation that the running installer card is the target.

**MicroSD + one NVMe:**

- Keep firmware and `gen-0000` on SD.
- Default r9 boot to SD for initial RV2 support.
- Suggest Fossil, swap, Venti data, and index on NVMe.
- Allow moving r9 boot to NVMe only with an explicit supported SPI-NOR/SD firmware path.

**MicroSD + two or more NVMe devices:**

- Offer a simple split layout first, such as Fossil/swap/index on one device and arenas on another.
- After aggregate support lands, offer mirror as the redundancy-oriented suggestion and stripe only with its data-loss warning.
- Show per-disk allocations and total logical usable capacity before apply.

These are suggestions, not restrictions on independent role assignment.

### 5.4 Same-SD apply contract

A same-card install must:

1. Identify the actual installer boot disk and all mounted/open dependencies.
2. Stage packages, configuration, credentials, and recovery requirements in RAM or on another safe device before mutation.
3. Distinguish the unit directory (`/dev/sdF0`) from the raw whole-disk file (`/dev/sdF0/data`).
4. Read and record actual MBR/GPT, FAT, FSBL/OpenSBI/U-Boot, and `gen-0000` extents.
5. Use a board-specific reserved-region map; never assume the generic 8 KiB planner offset protects firmware.
6. Preserve the exact required ranges rather than a newly calculated overlapping range.
7. Create the new partition table and NVRAM role before attempting to validate/open the new NVRAM device.
8. Keep `gen-0000` as default until the configured generation passes activation health checks.
9. Prove reboot into both the installed generation and the recovery installer.

Pre-erasure staging and signature/capacity failures leave the old card untouched. Post-erasure failure may destroy the old node, but must leave the promised recovery path intact.

### 5.5 Review and destructive apply

The review page must show:

- Every selected disk's stable identity and current boot-media status.
- Every partition's start, size, role, and logical aggregate membership.
- Fossil install minimum/recommendation and snapshot headroom.
- Venti index suggestion and estimated capacity.
- Probed RAM and swap suggestion.
- Exact preserved firmware/recovery ranges.
- Mirror/stripe usable capacity and failure warnings when supported.
- Every disk that will be erased and every disk that will remain untouched.

Factory apply must consume this plan unchanged. Any late change invalidates confirmation and returns to review.

## 6. Execution phases

### Phase A0 — Ground rules, baseline, and hardware evidence

1. Inspect current tree and record drift from this plan in `EXECUTION.md`.
2. Run existing host/QEMU baselines, including `gates/riscv64/boot-smoke.sh`; state explicitly that this is QEMU-only.
3. Boot a known-good vendor RV2 SD with UART attached and capture:

   ```text
   version
   bdinfo
   mmc list
   mmc dev 0
   mmc info
   part list mmc 0
   dm tree
   fdt addr ${fdtcontroladdr}
   fdt print /chosen
   fdt print /cpus
   fdt print /reserved-memory
   ```

4. Record FSBL/OpenSBI/U-Boot versions, actual RAM banks, reserved ranges, UART properties, SD partitions, and firmware load addresses.
5. Preserve the vendor card and do not modify SPI NOR.
6. Add a read-only replacement for the RISC-V NVMe probe before any NVMe is attached. Keep NVMe disabled in initial RV2 configs.

**Exit:** reproducible vendor boot evidence and a safe, non-destructive r9 storage-probe policy.

### Phase A1 — Minimal RV2 platform and serial kernel

1. Add `riscv64/src/platform/orangepi_rv2/` and explicit platform selection; do not let `orangepi_rv2` fall through to `virt`.
2. Add an RV2 kernel configuration and DTB/FDT supply using the measured board data.
3. Wire the portable XScale/PXA UART with shifted 32-bit MMIO and `IER_UUE`, IRQ 42, and 115200 baud. Keep an early SBI/console diagnostic path where useful.
4. Parse both RAM banks and all reserved-memory ranges. Support 2/4/8 GiB variants without hard-coded capacity.
5. Wire PLIC, timer, and SBI HSM only after their FDT properties are validated. Start with one hart if that gives a simpler first checkpoint.
6. Make low-2 GiB DMA availability mandatory for affected K1 devices; do not silently fall back above the device-visible window.
7. Produce serial evidence of platform identification, RAM, reserved memory, and clean reachability of a controlled checkpoint.

**Exit:** two consecutive RV2 serial boots with correct UART and memory evidence, no NVMe, and no writes to SD/NVMe/NOR.

### Phase A2 — SDHCI and `#S`

1. Initialize the K1 SD controller, clocks, pins, card detect, and required 16-bit register-access quirk.
2. Implement card detection and read-only block access first.
3. Publish a stable `#S` unit and partition aliases; document the SD-to-`sdF0` assignment.
4. Validate MBR/GPT and actual partition extents against U-Boot evidence.
5. Add carefully scoped write tests only on sacrificial media after read-only behavior is proven.
6. Prove no-NVMe operation and that removing an NVMe device never affects SD discovery.

**Exit:** two consecutive RV2 boots that enumerate and read the installer SD through `#S`, with matching geometry and no storage corruption.

### Phase A3 — RISC-V userland and bootable installer image

1. Add canonical RISC-V architecture naming throughout Nix, Rust schema, package store, installer, and image code. Record the chosen `system.arch`, `objtype`, target triple, and linker conventions rather than reusing x86_64 fallbacks.
2. Add RISC-V userland target/linker support and build the minimal required programs.
3. Add RV2 node profile and kernel package mapping.
4. Package FSBL/OpenSBI/U-Boot or use a documented vendor-firmware path, with board-specific reserved regions and DTB.
5. Build a minimal serial/paqfs image first, then the installer initrd/image. Do not begin with the full GUI as the first hardware milestone.
6. Boot to a real userland/installer entry rather than the current smoke-and-shutdown main.
7. Keep NVMe disabled and prove the installer sees only the SD.

**Exit:** two consecutive SD boots into the intended r9 userland/installer environment with working storage inventory.

### Phase B1 — Safe single-disk apply and authoritative plan

This host-side work may run in parallel with A1–A3.

1. Introduce the authoritative `InstallPlan` and migrate the existing single-disk path without changing its intended classic defaults.
2. Make factory reset consume reviewed per-disk geometry and role paths instead of recomputing/forcing Fossil.
3. Correct raw whole-disk handling and sector-size validation.
4. Replace silent allocation truncation with early per-role minimum/capacity errors.
5. Fix blank-disk NVRAM sequencing.
6. Preserve actual boot/FAT/recovery extents using board-specific reserved maps.
7. Add host mock tests for stock Pi SD, blank SD, same-SD, wrong paths, torn tables, insufficient space, and power-loss checkpoints.
8. Keep the existing pre-erasure package/signature guarantees intact.

**Exit:** host tests prove the reviewed plan is the applied plan and same-SD safety logic preserves all actual required ranges.

### Phase B2 — RAM probing and working swap

1. Populate RAM inventory from real kernel/FDT information on every supported architecture; remove silent 4096 MiB fallback from live probes.
2. Implement editable `min(RAM/2, 8 GiB)` suggestions and constrained-media behavior.
3. Attach the selected raw swap partition during installed boot and preserve the compressed-RAM tier as a separate setting.
4. Test minimum/invalid devices, attachment failure, one-device policy, generation metadata accounting, and actual page-out/page-in under pressure.

**Exit:** swap is not merely allocated/emitted; it is attached and exercised, with RAM-derived review values matching hardware.

### Phase B3 — Simple multi-disk role assignment

1. Add independent boot, NVRAM, Fossil data/index, Venti data/index, and swap assignments.
2. Generate and apply per-disk layouts with stable identity checks.
3. Format each store/index with the correct associated block count.
4. Keep one effective Venti data/index device until Phase C; reject unsupported extra devices explicitly.
5. Implement SD-only, SD+one-NVMe, and simple split multi-NVMe review/apply flows.
6. Prove unselected disks remain byte-identical and late plan changes invalidate confirmation.

**Exit:** host and RV2 evidence for SD-only and simple multi-disk installations, including reboot and recovery.

### Phase A4 — K1 PCIe/NVMe

This may proceed in parallel with B3 after A1/A2 and the read-only probe are complete.

1. Implement GPIO 116 power, APMU/PERST, combo-PHY calibration, two-lane link setup, ASPM-L1 quirk, and K1 DMA translation for both slots.
2. Use read-only identify/namespace/read probes; never write LBA 0 or any other sector for verification.
3. Publish stable NVMe `#S` units and record controller/slot/model/serial identity.
4. Prove absent-device behavior for each slot and mixed SD/NVMe discovery.
5. Enforce low-2 GiB DMA for affected operations and test both slots with sacrificial devices.
6. Add NVMe installer targets only after read/write/flush behavior is validated independently of the installer.

**Exit:** two consecutive RV2 boots per available NVMe configuration with safe read-only probe evidence and stable storage enumeration.

### Phase C — Real mirror/stripe support

1. Write a focused runtime design before code: aggregate `BlockDevice` semantics, block size, capacity, error handling, flush/discard, initialization, failure, replacement/resync, and boot discovery.
2. Implement single/mirror/stripe explicitly; do not overload a list whose current behavior is “first only.”
3. Define whether each layout applies to arenas, indexes, or both and make the generated configuration match that definition.
4. Format through the correct logical store geometry and associate indexes exactly.
5. Add deterministic model tests for short reads/writes, member failure, flush errors, unequal sizes, recovery, and reboot.
6. Only then expose mirror/stripe in the installer with capacity and failure warnings.
7. Test physical member removal/failure only on sacrificial devices and document recovery limitations honestly.

**Exit:** mirror/stripe work at runtime, not just in partition planning, with tested failure semantics and installer integration.

### Phase D — Documentation and final evidence

Update:

- `docs/installer/README.md` and acceptance matrix.
- `docs/installer/destructive-reset.md`.
- `docs/r9-inst-cmd-design.md` where current behavior now matches or intentionally changes.
- `docs/r9-nix-options-reference.md` through its normal generation process.
- RV2 boot/install guide with firmware, UART, SD-only, NVMe, mirror/stripe, and recovery instructions.
- This directory's `EXECUTION.md` with exact revisions, commands, hardware, results, and limitations.

All live claims require actual RV2 serial/storage evidence. QEMU success is not a substitute.

## 7. Verification matrix

### 7.1 Host and model tests

- Current single-disk classic layout compatibility where intended.
- Preview plan equals apply plan byte-for-byte/field-for-field.
- Fossil-only, Venti-only, combined, and diskless validation.
- Every format minimum at `min-1`, `min`, and `min+alignment`.
- No silent truncation on small disks.
- Index association with correct and incorrect store block counts.
- RAM probe values and swap suggestions for 2/4/8/16 GiB.
- Swap minimum, attach, pressure, and failure behavior.
- Same-SD actual FAT/firmware extent preservation.
- Blank-disk NVRAM creation/validation order.
- Raw `/dev/sdF0/data` versus unit-directory handling.
- Multiple disks with independent roles and unselected-disk byte preservation.
- Unsupported multiple Venti devices rejected before Phase C.
- Mirror/stripe capacity, failure, flush, and recovery tests after Phase C.
- Nix/Rust schema parity and option audit on every newly supported architecture.

### 7.2 Baseline commands

Adapt to the current tree and run affected suites plus clippy. Baseline commands include:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml
cargo test -p r9-nixcfg
cargo test -p venti
cargo test -p fossil
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo xtask check
cargo xtask test
nix flake check --no-build
gates/riscv64/boot-smoke.sh
```

Run new RV2 cross-builds and hardware gates twice consecutively. Record pre-existing failures with a control rather than attributing them to this work without evidence.

### 7.3 Required RV2 hardware scenarios

1. Vendor SD boot and FDT/UART inventory.
2. Minimal r9 serial boot, microSD only.
3. `#S` SD enumeration/read and geometry comparison.
4. Installer userland on SD with no NVMe.
5. Same-SD install, installed-generation reboot, and `gen-0000` recovery reboot.
6. SD + one NVMe with independent role assignment.
7. SD + two NVMe simple split layout, if drives are available.
8. Swap attachment and actual memory-pressure behavior.
9. Mirror and stripe after Phase C, including member-failure/recovery evidence.
10. Cancellation and pre-erasure failure cases proving no media changes.

Store raw logs, captures, and disk evidence under the repository's untracked gate/evidence area, for example `target/gates/orangepi-rv2/`. Put concise commands, hashes, and verdicts in `EXECUTION.md`.

## 8. Primary file map

Re-ground this list before editing; it is a baseline map, not an exclusive ownership list.

| Area | Baseline paths |
|---|---|
| RISC-V platform dispatch | `riscv64/src/platform/mod.rs`, `riscv64/src/platform/virt/` |
| RV2 platform to add | `riscv64/src/platform/orangepi_rv2/` |
| RISC-V configs/DTB | `riscv64/lib/` |
| RISC-V main/NVMe probe | `riscv64/src/main.rs`, `riscv64/src/platform/virt/nvme.rs` |
| Portable K1 drivers | `drivers/src/{soc,serial,storage,net}/` |
| DMA policy | `riscv64/src/dma.rs` |
| Board defaults | `nix/hardware/boards/orangepi-rv2.nix`, `nix/hardware/soc/spacemit-k1.nix` |
| Nix architecture/image | `nix/modules/r9-node-options.nix`, `nix/launch/image.nix`, `flake.nix` |
| Installer model/UI | `sys/src/libstd_r9/examples/inst/src/{wizard,gui,tui,lib}.rs` |
| Factory apply | `sys/src/libstd_r9/examples/r9-rebuild/src/{factory,partition,generation,storage}.rs` |
| Venti format/index | `venti/src/{format,disk_index,store,plan}.rs` |
| Fossil store | `fossil/src/fs.rs`, `sys/src/libstd_r9/examples/fossilsrv/` |
| Venti server | `sys/src/libstd_r9/examples/ventisrv/` |
| Swap | `port/src/{swap,swap_blk,devsd}.rs`, `examples/boot/src/lib.rs` |
| Installer documentation | `docs/installer/`, `docs/r9-inst-cmd-design.md` |
| Hardware research | `docs/bare-metal-targets-orangepi5-rv2.md` |

## 9. Acceptance criteria

The complete work is done when:

1. RV2 boots from SD into r9 userland with correct UART, RAM, reserved-memory, and `#S` behavior.
2. A no-NVMe same-SD installation completes and reboots into the installed generation while retaining a proven `gen-0000` recovery path.
3. The installer probes actual RAM, suggests `min(RAM/2, 8 GiB)` swap, and attaches/exercises the selected swap device.
4. Fossil sizing is independent of Venti sizing and accounts for the selected installation plus snapshot/write headroom.
5. Venti index suggestions are editable policy, and every index matches its associated logical store exactly.
6. Any subset of NVMe disks can be selected with independent role assignment; unselected disks remain untouched.
7. The reviewed plan is exactly the plan applied, with no hidden recomputation or truncation.
8. Simple multi-device roles work before mirror/stripe are offered.
9. Mirror/stripe, when offered, are real runtime layouts with tested capacity, failure, boot, and recovery behavior.
10. Host, parity, cross-build, and applicable hardware checks pass twice, with exact evidence and no unsupported claim of RV2 readiness.

## 10. Explicit non-goals for early phases

- Full GUI installer as the first RV2 boot milestone.
- NVMe before serial, memory, SDHCI, and read-only probe safety.
- SPI-NOR updates during initial bring-up.
- Treating multiple configured paths as aggregation without runtime support.
- Automatic RAID resync/management claims without an implementation.
- A fixed Fossil/Venti or swap/RAM capacity ratio.
- Silent fallback to x86_64, `virt`, 4 GiB RAM, or high DMA addresses.
- Changing unrelated desktop, mesh, or storage-format behavior.
