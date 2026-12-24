# Orange Pi RV2 storage installer — execution record

- **Plan:** [`PLAN.md`](PLAN.md), handoff [`HANDOFF.md`](HANDOFF.md)
- **Started:** 2026-12-23
- **Worktree / branch:** `/home/req/code/wt-rv2-installer` on `feat/orangepi-rv2-storage-installer`
- **Base revision:** `0478475b45ac00944aef2ee2c4144ebb1c2edcdc` (`main` == `origin/main` at start)
- **Plan baseline revision:** `82fdc5d4` (plan written against this revision; see drift below)
- **Evidence area:** `target/gates/orangepi-rv2/` (untracked)

All evidence below is split by venue: **host**, **QEMU**, or **physical RV2**. No
physical-RV2 result is claimed unless the capture is present in the evidence
area and the serial/storage facts are recorded here.

## Venue and safety state

- Host: `teeniebox`, `Linux 7.4.0-rc7 x86_64` (NixOS), x86_64 KVM host.
- Physical RV2: **not attached to this host at start**. There is no
  `/dev/ttyUSB*`, `/dev/ttyACM*`, or `/dev/serial/by-id/*`; `lsusb` shows no
  USB-UART bridge. The only removable-media device is an Alcor Micro card
  reader (`/dev/sda`, `/dev/sdb`, both 0 B). The vendor SD and the RV2 UART are
  therefore **not reachable from this checkout yet**; Phase A0 hardware
  evidence is blocked until the RV2 + 3.3 V UART is connected (or the owner
  directs a different venue).
- No destructive operation was run against any physical device. Only the
  host's own NVMe (`/dev/nvme0n1`, root/Nix store/swap/boot) and the empty card
  reader were visible.
- SPI NOR, vendor SD, and all RV2 media are untouched.

## 1. Phase A0 — tree inspection and drift (2026-12-23)

`git fetch origin` was run first; `HEAD...origin/main` was `0 0` at
`0478475b`. Fourteen commits landed between the plan's baseline `82fdc5d4` and
this checkout (`git log 82fdc5d4..0478475b`): mostly `inst` GUI/font/network
changes and `rio` window-notice fixes. The plan's intent still matches the
code, but several line references and two safety/config facts have drifted.

### Verified plan findings

| Plan finding | Current checkout evidence |
|---|---|
| Single selected disk drives all role paths | `inst/src/wizard.rs:611` (`selected_disk_idx`), `:820-821` (`active_disk`), `:2237` (`dev_base`), `:2551-2565` (Venti/Fossil role paths); `inst/src/gui.rs:1535` only sets the index. |
| Planner duplicates policy and truncates silently | `inst/src/wizard.rs:292-339` and `r9-rebuild/src/partition.rs:69-112` both use 8 KiB alignment, 128 MiB `9fat`, 4 MiB `r9nvram`, fixed 2 GiB swap when disk >= 8 GiB, 65%/6%/remainder combined, and silently `min(available)` truncation. |
| Factory reset recomputes and forces Fossil | `r9-rebuild/src/factory.rs:622-631` calls `plan_disk_layout(total, want_venti, true)`; `inst/src/lib.rs:497-596` invokes `r9-rebuild factory-reset` with one `--disk-device`. |
| Current wipe preserves only the newly planned `9fat` range | `r9-rebuild/src/partition.rs:405-430` zeroes `[0, 9fat.start)` and `[9fat.end, total)`; `xtask/src/flash.rs:173-176` shows the Pi image FAT starts at 1 MiB while the planner starts `9fat` at 8 KiB. |
| RAM default is fabricated and not probed | `inst/src/wizard.rs:186` (`total_ram_mib`), `:200` (`default 4096`), `:344-405` (`probe_system_hardware` never updates RAM). The design-doc sketch `parse_ram_mib_from_swap` is not present in the current wizard. |
| Swap is not formatted or attached | `r9-rebuild/src/partition.rs:320-323` says swap is not formatted; `sys/src/libstd_r9/examples/boot/src/lib.rs:479-482` writes only `start` to `#c/swap` instead of attaching `boot.swap.partition`. |
| Multiple arenas/indexes are not aggregated | `r9-rebuild/src/generation.rs:257-274` passes only `.first()` arena and `.first()` index to `ventisrv`; `ventisrv/src/main.rs:44-78` accepts one `--dev` and one `--index`. |
| Venti/Fossil format minimum | `venti/src/format.rs:16-33` (`MIN_DEVICE_SIZE = 65,536 + 64 × (65,536 + 1,024) = 4,325,376` bytes = 4.125 MiB). |
| Disk index geometry | `venti/src/disk_index.rs:20-33` (4 KiB header, 85 entries/bucket), `:274-358` (minimum/plan); apply validation requires `isect0 >= 32 KiB` at `r9-rebuild/src/partition.rs:385-387`. |
| Swap hard limits and tiers | `port/src/devsd.rs:1016-1036` (`open_swap_device`: trusted `#S`, `ORDWR`, >= one 4 KiB block); `port/src/swap_blk.rs:272-281` (`u32::MAX` slot cap, 8 bytes/slot watermark); `port/src/swap.rs:205-216` (256 MiB/1 GiB/4 GiB compressed-RAM tiers). |
| RV2 is not bootable | `riscv64/src/platform/mod.rs:1-9` has only `nezha` and `virt`; `riscv64/lib/` has only `config_default.toml` and `config_virt.toml`; `riscv64/src/platform/virt/devcons.rs:13-20` unwraps `ns16550a`; `riscv64/src/main.rs:268-323` is smoke + `sbi::shutdown`; `nix/modules/r9-node-options.nix:174` and `nix/launch/image.nix:67-80` reject `riscv64`. |
| Low-2 GiB DMA can fall back above 2 GiB | `riscv64/src/dma.rs:56-83` returns a `low_2g=false` fallback; `DmaPool::from_window` passes `w.low_2g` as `enforce_low_2g`, so the fallback is accepted. QEMU `virt` needs the fallback; RV2 must enforce low-2 GiB. |
| NVMe probe writes LBA 0 | `riscv64/src/platform/virt/nvme.rs:181-199` builds a pattern, calls `ctrl.write(1, 0, 1, ...)` and `ctrl.flush(1)`, then reads LBA 0 back (`verify`). |

### Drift and discrepancies recorded

1. **Line-number drift:** `inst/src/wizard.rs` role paths moved from the
   plan's `:2199-2206`/`:2247-2251`/`:2511-2533` to `:2237`/`:2287`/`:2551-2565`;
   `inst/src/gui.rs` disk selection moved to `:1535`;
   `inst/src/lib.rs` factory-reset apply is `:497-596`;
   `r9-rebuild/src/factory.rs` is `:622-631` and `:710-890`;
   `r9-rebuild/src/partition.rs` planner/validator/wipe are `:69-112`,
   `:363-403`, `:405-430`.
2. **RV2 board metadata already exists, platform does not:** `riscv64/Cargo.toml:63`
   declares `board-orangepi-rv2`; `drivers/Cargo.toml:120` has the board driver
   bundle; `nix/lib/hardware.nix:55`, `nix/modules/r9/hardware.nix:49` and
   `nix/hardware/boards/orangepi-rv2.nix` know `orangepi_rv2`. But there is no
   `riscv64/src/platform/orangepi_rv2/` and no RV2 kernel config/DTB/profile.
3. **Unknown platform falls through to `virt`:** `riscv64/src/platform/mod.rs:5-9`
   uses `#[cfg(any(test, platform = "virt", not(platform = "nezha")))]` for the
   `virt` module and re-export. Adding a platform name without changing this
   would silently compile the `virt` platform; Phase A1 must make
   `orangepi_rv2` explicit and not fall through.
4. **RV2 board default enables NVMe:** `nix/hardware/boards/orangepi-rv2.nix:9`
   sets `hardware.drivers.storage.nvme.enable = lib.mkDefault true`, which
   conflicts with A0's "keep NVMe disabled in initial RV2 configs". Corrected
   in the A0 change (see below).
5. **RISC-V lint cfg list:** `riscv64/Cargo.toml:71-73` declares only
   `platform = "nezha"` and `"virt"` for `unexpected_cfgs`; adding
   `orangepi_rv2` in A1 requires updating this list.
6. **Rust schema/package-store also reject `riscv64`:** the plan names the Nix
   checks, but the Rust side has the same gap:
   `sys/src/lib/r9-nixcfg/src/schema/mod.rs:751-770` has only `X86_64` and
   `Aarch64` (`normalize_arch("riscv64") == None` is asserted at `:746`), and
   `sys/src/lib/r9-pkgstore/src/lib.rs:61-90` has only `Amd64`/`Arm64`.
   `sys/src/lib/r9-nixcfg/src/schema/hardware.rs:328` already knows
   `riscv64 -> orangepi_rv2`, and `xtask` knows `Arch::Riscv64` for kernel
   builds (`xtask/src/std_build.rs:50`) but rejects it for package publishing
   (`xtask/src/main.rs:3809`) and has no Harvey image manifest (`:3845`).
   Phase A3 must carry the canonical RISC-V naming through these layers.
7. **RV2 board feature exists on every kernel crate:** `riscv64/Cargo.toml:63`,
   `aarch64/Cargo.toml:54` and `x86_64/Cargo.toml:53` all declare
   `board-orangepi-rv2`; only the `riscv64` crate can actually use it. This is
   metadata drift, not a working target.
8. **Partition formatter assumes one arena set:** `r9-rebuild/src/partition.rs:330-340`
   sums block counts of all `arenas*` partitions and formats every `isect*`
   with that sum. This is a single-logical-store assumption; Phase B3/C must
   associate each index with its own logical store.
9. **Stale design-doc sketch:** `docs/r9-inst-cmd-design.md:199-200` says
   `swap: min(RAM / 2, 8 GiB)` and `4% isect0 (>= 5.8% of arenas)`, while the
   actual planner in the checkout still allocates fixed 2 GiB swap and 6%
   `isect0`. The design doc is a sketch, not current behavior; Phase D must
   update it.
10. **Installer docs are Pi-specific:** `docs/installer/README.md` is titled for
   Raspberry Pi 4B and its CLI flags list only `--arch <x86_64|aarch64>`;
   `docs/installer/destructive-reset.md` matches the factory-reset contract.
11. **No hardware attachment:** no RV2 UART or vendor SD is visible on this host
   (details above). A0 steps 3–4 (vendor boot/FDT/UART capture) remain blocked.

## 2. Phase A0 — host/QEMU baselines

Raw logs: `target/gates/orangepi-rv2/a0/`. The commands run from the worktree
at base `0478475b`; results are recorded in `*.log` and `*.rc` files.

| Command | Venue | Result |
|---|---|---|
| `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml` | host | PASS (all suites ok, rc=0; `a0/inst.log`) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml` | host | FAIL (rc=101; all suites pass except pre-existing `fixture_scripts_and_image_assembly_wire_installer_routing_and_minimal_namespace`, `a0/r9-rebuild.log`) |
| `cargo test -p r9-nixcfg` | host | INVALID COMMAND in this checkout (rc=101: `r9-nixcfg` is excluded from the root workspace); see corrected command below |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` | host | PASS (rc=0; `a0/r9-nixcfg-corrected.log`) |
| `cargo test -p venti` | host | PASS (rc=0; `a0/venti.log`) |
| `cargo test -p fossil` | host | PASS (rc=0; `a0/fossil.log`) |
| `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` | host | PASS (rc=0; `a0/nixcfg-parity.log`) |
| `cargo xtask check` | host | PASS (rc=0; `a0/xtask-check.log`) |
| `cargo xtask test` | host | PASS (rc=0; `a0/xtask-test.log`) |
| `nix flake check --no-build` | host | PASS (rc=0; `a0/flake-check.log`) |
| `gates/riscv64/boot-smoke.sh` | QEMU virt | PASS (rc=0; `a0/riscv64-boot-smoke.log`; `PCIe ECAM ok nvme=absent`, `DMA pool ok ... low2g=no` as expected for QEMU virt) |

QEMU results are explicitly QEMU-only and are not RV2 hardware evidence.

### Baseline failure control and command drift

- **`cargo test -p r9-nixcfg` is not a valid command here.** `Cargo.toml:1-16`
  excludes `sys/src/lib/r9-nixcfg` from the root workspace and the crate has
  its own `[workspace]`. The plan's baseline command fails before compiling
  (`error: package r9-nixcfg cannot be tested because it requires
  dev-dependencies and is not a member of the workspace`). The corrected
  command is `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml`;
  its result is recorded above (`a0/r9-nixcfg-corrected.log`, PASS, rc=0).
- **Pre-existing `r9-rebuild` test failure at the base commit:**
  `fixture_scripts_and_image_assembly_wire_installer_routing_and_minimal_namespace`
  (`sys/src/libstd_r9/examples/r9-rebuild/tests/installer_routing.rs:384`)
  asserts that `fn r9_installer_session` in
  `xtask/fixtures/root/rc/lib/rcmain` contains no `rio`/`#I`/`#l` lines, but
  commits `7bcbf26f` and `7b6236be` added the rio GUI path to that function.
  The fixture and test are byte-identical between `main` at `0478475b` and this
  worktree; this is a base-tree failure, not caused by this work.

## 3. Phase A0 — changes

### A0 safety change — read-only NVMe probe, RV2 NVMe disabled

Files changed:

- `drivers/src/storage/nvme.rs`: added
  `NvmeController::probe_read_lba0(nsid)`, which zeroes the local DMA data
  buffer and submits exactly one READ of LBA 0 (`nlb = 1`); it never submits
  WRITE, FLUSH, or DSM.
- `drivers/src/storage/nvme_tests.rs`: added
  `read_only_probe_submits_only_a_read`; it asserts the only submitted I/O
  SQE is `NVM_OP_READ` for LBA 0 with one block and exactly one SQ doorbell
  write (no write/flush command can have been submitted).
- `riscv64/src/platform/virt/nvme.rs`: `probe_and_bind` now calls
  `probe_read_lba0(1)` instead of the pattern write/flush/read-back; the
  report field is `read_ok` (formerly `verify`); `namespace_present` requires
  `nsze > 0`. The probe still performs controller reset/identify/queue setup
  and never writes a media sector.
- `riscv64/src/main.rs`: output now reports `NVMe read-only probe ... read_ok=`
  and a failed probe says `NVMe read-only probe FAILED`.
- `nix/hardware/boards/orangepi-rv2.nix`: `hardware.drivers.storage.nvme.enable`
  now defaults to `false` for initial RV2 bring-up (enable only after the
  read-only probe and K1 PCIe/NVMe support are validated in A4).
- `docs/orangepi-rv2-storage-installer/EXECUTION.md`: this record.

Evidence (host/QEMU only):

- `cargo test -p drivers --lib --tests` — PASS, 652 tests
  (`a0/nvme-readonly-drivers-test.log`).
- `cargo clippy -p drivers --lib --tests` — rc=0; only pre-existing warnings,
  none in the changed NVMe files (`a0/nvme-readonly-clippy-drivers.log`).
- `cargo xtask check` — PASS (rc=0; `a0/nvme-readonly-xtask-check.log`).
- `gates/riscv64/boot-smoke.sh` — PASS twice consecutively on QEMU virt
  (`a0/nvme-readonly-boot1.log`, `a0/nvme-readonly-boot2.log`); the boot
  reports `PCIe ECAM ok nvme=absent`, so no NVMe device was exercised here.
  Physical RV2 NVMe evidence remains pending A4.

## 4. Revision drift during execution

While Phase A0 was running, `origin/main` advanced from `0478475b` to
`99fe1fd7`:

- `48770653` `raspi4b: 1080p default and V3D atlas for full-screen GUI`
- `ff3e10e5` `inst: readable TTF cells, in-GUI apply, and same-card deploy`
  — touches `inst/src/{gui,lib,wizard}.rs`, `inst/src/widget/flow.rs`,
  `r9-rebuild/src/bootstrap.rs`, and `r9-rebuild/tests/installer_routing.rs`
- `99fe1fd7` `devcons: add #c/reboot and the raspi4b PM reset hook`

The branch was based on `0478475b` during A0 and was rebased onto
`99fe1fd7` for landing. The `ff3e10e5` same-card deploy work overlaps
Phase B1 and the `installer_routing.rs` test touched there may clear the
pre-existing failure recorded above; B1 must be re-grounded against the
landed tip before starting.

## 5. Blockers

- **A0 hardware evidence (steps 3–4):** physical RV2 + 3.3 V UART at 115200 8N1
  are not attached to this host. Reproduction: `ls /dev/ttyUSB* /dev/ttyACM*
  /dev/serial/by-id/*` returns no devices; `lsusb` shows no USB-UART bridge;
  `/dev/sda` and `/dev/sdb` are 0 B on an Alcor card reader. Need the owner to
  attach the RV2 UART/vendor SD to this host (or designate the RV2 venue) before
  recording `version`, `bdinfo`, `mmc list`, `mmc info`, `part list mmc 0`,
  `dm tree`, and the FDT prints in `PLAN.md` A0.3.

---

## 6. A1–A3 continuation — venue, branch and commit set (2026-12-24)

- **Venue:** macOS arm64 host (`aarch64-apple-darwin`), QEMU 11.1.2 `virt`
  with OpenSBI 1.8.1, Nix 2.35.6 / Determinate Nix 3.24.3. This is not the
  Linux `teeniebox` venue of the A0 record above.
- **Hardware state:** no physical Orange Pi RV2, UART, vendor SD, or NVMe is
  attached. **No physical RV2 result is claimed anywhere below.** Every
  result is host, cross-build, or QEMU `virt` control evidence.
- **Branch:** `feat/rv2-platform` in this worktree. `main` was merged at
  `702c6867` when the other agent's work landed on `main` (`9abe5c9b`); no
  push or merge to `main` was performed.
- **Evidence area:** untracked `target/gates/orangepi-rv2/`. The latest
  continuation logs are in `target/gates/orangepi-rv2/a3-final/`; earlier A1/A2
  and repeated-run logs remain in the same untracked evidence tree.
- **Continuation commits:**

  | Commit | Purpose |
  |---|---|
  | `3d48e4b2` | A1/A2 RV2 platform, UART, FDT/memory/PLIC, low-2-GiB DMA, portable SD card and read-only `#S` foundation |
  | `26723b94` | canonical `riscv64` naming, RV2 profile/kernel package prep, explicit riscv64 image refusal before userland existed |
  | `4c1681f7` | fix stale pkgstore, `inst` short-path, and `r9-rebuild` installer-routing controls |
  | `702c6867` | merge `main` into `feat/rv2-platform` |
  | `8b9e1b90` | RISC-V libstd target/linker script and PAL entry/syscall ABI |
  | `4df3d21f` | RISC-V syscalls, namespace/namec file operations, ELF exec, page allocator, initrd boot path |
  | `4cc2559c` | `riscv64` bootfs/install paqfs manifests and bootstrap fixtures |
  | `c64f72cf` | minimal RV2 bring-up profile (no authority/discover/CPU package closure) |
  | `0dc04229` | shared-memory threads, note delivery, default device binds, relocatable installer namespace fixture |
  | `63a0855c` | UART RX ring buffer and console input drain for userland reads |
  | `9604d50b` | `inst` desktop geometry leaf support exposed by the merged main schema |
  | `3dad2e0b` | register `rhello` as a single-name staged binary in the multicall check |
  | `333e742c` | fix non-RISC-V timer cfg overlap and document unsafe proc blocks |
  | `dbd902ca` | update stale V3D render-order assertion in xtask boot test |
  | `54ff3986` | route the riscv64 paqfs installer image into the gen-0000 installer session |

## 7. Phase A1 — minimal RV2 platform and serial kernel

Status: **host cross-build and host unit/clippy checks pass; physical RV2
serial evidence is blocked by no attached board.**

- Added `riscv64/src/platform/orangepi_rv2/`:
  - `board.rs` — K1 board facts and FDT parsing: target compatible
    (`xunlong,orangepi-rv2` / `spacemit,k1`), UART0 `0xD401_7000` with PLIC
    IRQ 42, `reg-shift=2`, `reg-io-width=4`, PLIC `0xE000_0000` / 159
    sources, 24 MHz timebase, 64-byte cache block, multi-bank RAM,
    `/reserved-memory`, CPU feature/id parsing, explicit low-2-GiB DMA
    requirement.
  - `devcons.rs` — shifted 32-bit XScale/PXA 16550-compatible console at
    115200, `IER_UUE`, RX byte counter, and an IRQ-fed SPSC RX ring drained by
    `port::devcons::read`; no interrupt-context echo.
  - `memmap.rs`, `plic.rs`, `mod.rs` — Sv39 identity map (W^X kernel
    sections, cacheable RAM banks, device windows), PLIC/UART source setup,
    explicit platform selection, serial diagnostics, and `devices_init` hook.
  - `riscv64/lib/config_orangepi_rv2.toml` — `platform = "orangepi_rv2"`,
    `board-orangepi-rv2`, `dev = ["sd"]`.
- `riscv64/src/dma.rs`: `select_window_for_policy(..., require_low_2g)` and a
  host test proving the above-2-GiB fallback is rejected on RV2 when the
  low-2-GiB window is required; `riscv64/src/main.rs` fails closed on RV2.
- `riscv64/src/platform/mod.rs`, `riscv64/Cargo.toml`, workspace `Cargo.toml`:
  explicit `platform = "orangepi_rv2"` cfg; virt no longer silently chosen for
  an unknown/RV2 platform.
- `nix/hardware/boards/orangepi-rv2.nix`: NVMe remains disabled by default;
  README image profile uses only the minimal bring-up closure (`c64f72cf`).

Host evidence (all logs under `target/gates/orangepi-rv2/a3-final/` unless
noted):

- `cargo test -p riscv64 --bins --target aarch64-apple-darwin` — **53 passed**
  (`riscv-host.log`, rc=0), including synthetic FDT board/memory/reserved/PLIC/
  UART tests and SD policy tests.
- `cargo xtask build --arch riscv64 --config orangepi_rv2` — pass
  (`build-orange-rv2.log`, rc=0).
- `cargo xtask clippy --arch riscv64 --config orangepi_rv2` — rc=0
  (`clippy-riscv-rv2.log`; pre-existing warnings only).
- `cargo test -p drivers` — **823 passed** (`drivers.log`, rc=0).

**Not claimed:** no RV2 serial boot, no hardware UART/FDT capture, no PLIC,
timer, card, or firmware behavior on silicon; XScale shift/width/clock values
are reference- and FDT-derived and unverified on hardware.

## 8. Phase A2 — K1 SDHCI and read-only `#S` foundation

Status: **portable driver and read-only platform glue host-tested; no SD card
initialization/read/`#S` hardware evidence.**

- `drivers/src/storage/sd_card.rs` and `sd_card_tests.rs` add portable SD
  card bring-up over `drivers::sdhci`: reset, 3.3 V power, CMD0/CMD8, bounded
  ACMD41, CID/CMD3 RCA, CSD v2 geometry decode, CMD7/CMD16, 4-bit switch with
  1-bit fallback, and CMD18 MBR read with fallback. Mock-card tests cover
  success, timeouts, CSD bounds, CMD6 fallback, and read failure.
- `riscv64/src/platform/orangepi_rv2/sd.rs` wires K1 SDHCI0 at `0xD428_0000`
  / PLIC IRQ 99, GPIO 80 active-low card detect, strict 8/16/32-bit MMIO
  access (16-bit `HOST_CONTROL2` at `0x3E`), APMU/MPMU/APBS clock/reset
  sequencing, a timer-backed delay, read-only `#S` publication through
  `port::devsd`, and MBR partition registration.
- Write, flush, and discard requests are explicitly refused by
  `request_policy` during bring-up; host tests assert `T_IN` succeeds and
  `T_OUT`/`T_FLUSH`/`T_DISCARD` fail.
- `port/src/namec.rs` / `port/src/devsd.rs` already implement the `#S`
  device tree; the RISC-V syscall layer added in A3 now exposes the file,
  walk/open/read/stat and namespace calls needed to reach it from userland.
  This is plumbing only: no QEMU `virt` SD device or physical card was read.

**Not claimed:** no SD card initialization, block read, partition discovery,
`#S` userland read, write, or filesystem test on RV2. Pinctrl/SDHCI
calibration and the exact K1 clock sequence remain reference-derived and
unverified on silicon. No destructive media operation was performed.

## 9. Phase A3 — canonical RISC-V naming, userland syscalls, PAL and images

### 9.1 Chosen architecture and addressing conventions

- `system.arch = "riscv64"`, `objtype = "riscv64"`, xtask arch
  `riscv64`, kernel target triple `riscv64gc-unknown-none-elf`, kernel
  config `orangepi_rv2`, RV2 kernel profile `orangepi_rv2`, firmware enum
  `opensbi`.
- Canonical naming was carried through `r9-nixcfg` schema/emitters,
  `nix/modules/r9-node-options.nix`, boot-storage/hardware modules,
  `nix/launch/{image,plan,venue}.nix`, `nix/profiles/orangepi-rv2.nix`,
  `r9-pkgstore` (`PkgArch::Riscv64`), `r9-rebuild`, `inst`, `xtask`
  package publisher, and `r9Image` arch/objtype mapping. RISC-V no longer
  falls back to x86_64/aarch64 or a 4 GiB RAM or virt platform.
- Userland target: `sys/src/libstd_r9/targets/riscv64-unknown-r9.json`
  (`llvm-target = riscv64-unknown-none-elf`, ABI `lp64d`, static, code model
  `medium`, features `+m,+a,+f,+d,+c,+zicsr,+zifencei`, OS `r9`).
- User linker: `sys/src/libstd_r9/ld/riscv64-r9-user.ld`, image base
  `0x2000000000` (128 GiB, above the kernel identity window), one load per
  permission, page-aligned segments, `_end`.
- User stack/Tos constants: `USER_STACK_TOP = 0x2040000000`,
  `USTKSIZE = 16 MiB`, `USTOP = USER_STACK_TOP - USTKSIZE`.
- Syscall wire: number in `a7`, arguments in `a0..a4`, result in `a0`;
  kernel enables `sstatus.SUM` for validated user-page access in S-mode.
- `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/{raw,rt}.rs` and
  `sys/src/libstd_r9/overlay/files/std/src/sys/thread_local/key/r9.rs`
  provide `_start`, TLS/stack/Tos setup, RISC-V syscall wrappers, rfork
  stack handling, note handlers, and rdtsc equivalents.

### 9.2 Kernel userland, syscalls, processes and namespace

- `riscv64/src/syscall.rs` now dispatches the Plan 9 syscall set used by
  libstd_r9 and the installer: `OPEN`, `CREATE`, `CLOSE`, `DUP`, `PIPE`,
  `PREAD`, `PWRITE`, `SEEK`, `STAT`, `FSTAT`, `WSTAT`, `FWSTAT`, `REMOVE`,
  `FD2PATH`, `BIND`, `UNMOUNT`, `MOUNT`, `CHDIR`, `EXEC`, `BRK`,
  `SEGATTACH`, `SEGDETACH`, `SEGFREE`, `NOTIFY`, `NOTED`, `SLEEP`, `ALARM`,
  `RENDEZVOUS`, `SEMACQUIRE`, `SEMRELEASE`, `ERRSTR`, `FVERSION`, `NSEC`,
  `RFORK`, `AWAIT`, `EXITS`.
- `riscv64/src/proc.rs` adds process/FD/namespace lifetime, validated
  `usermem.rs` copies, demand-zero page faults, sharing and copy-on-rfork
  modes (`RFMEM`/`RFSTACK` with refcounted shared frames in
  `pagealloc.rs`), note queue delivery (`NOTIFY`/`NOTED`; notes without a
  handler terminate with their message), default binds for `#p /proc`,
  `#c /dev`, `#e /env`, `#d /fd`, `#s /srv`, and `spawn_init`.
- `riscv64/src/exec.rs`/`main.rs` mount the paqfs initrd as devroot, select
  `/init`, `/riscv64/init`, or other fallbacks, pass DTB `/chosen/bootargs`
  as user argv, add `-t` when the riscv64 init entry has no args, and enter
  the scheduler. With no initrd the original smoke self-check path is kept.
- Console input: `virt/devcons.rs` and `orangepi_rv2/devcons.rs` drain UART RX
  interrupts into an SPSC ring; `cons_drain` exposes reads so the installer
  TUI receives typed keys on QEMU virt.
- `cargo xtask std --arch riscv64 --program {rhello, inst, r9-rebuild,
  thrtest, proctest}` passed (fresh logs: `std-inst.log`, `std-r9-rebuild.log`,
  `std-thrtest.log`, `std-proctest.log`; `rhello` is built by `image --image
  bootfs`).

### 9.3 Paqfs manifests, installer image and Nix r9Image

- `xtask/manifests/riscv64/bootfs.toml`: minimal serial paqfs root with
  `/init` from `rhello.elf`, standard `/dev`, `/proc`, `/env`, `/fd`, `/srv`
  directories.
- `xtask/manifests/riscv64/install.toml`: 54-member serial installer medium
  with `/riscv64/init` (`init.elf`), `/riscv64/bin/{inst,r9-rebuild,rc,
  factotum,ramfs,bind,mount,cat,ls,coreutils,test,...}`, `/lib/namespace`,
  launch-base `rc/bin/{termrc,cpurc}`, `/rc/lib/rcmain`, bootstrap and
  install-root fixtures, and gen-0000 `installer.manifest`/`digest.blake3`
  fixtures. `/lib/namespace` binds `#c /dev`, `#d /fd`, `#e /env`, `#p /proc`,
  `#s /srv`, `/riscv64/bin /bin`, and `/rc/bin /bin`.
- `cargo xtask image --arch riscv64 --image bootfs` — pass, 13 members,
  `target/images/riscv64/bootfs.paq` sha256
  `1309b056ba811ffcdc7615bf18dd49e0bccfc3e6e55b748877f1e296377236b9`
  (`image-bootfs.log`).
- `cargo xtask image --arch riscv64 --image install` — pass, 54 members,
  `target/images/riscv64/install.paq` sha256
  `a399ca1766cdae33e864127bdb037cc80db1cd9fd204d5ddd7221059be84ff27`
  (`image-install.log`).
- Nix `r9Image.aarch64-darwin` for the RV2 profile builds both modes with
  `arch="riscv64"`, `kernelProfile="orangepi_rv2"`, `bootstrap=true`:
  - `installerMode="none"` — rc=0, meta `installerGeneration=null`, root.img
    1024 MiB, closure `bind,boot,cat,crlsync,fossilsrv,init,inst,ls,mount,
    paqfs,r9-git,r9-rebuild,rc` (`nix-image-none.log`).
  - `installerMode="full"` — rc=0, meta `installerGeneration=gen-0000`
    (`nix-image-full.log`).
  These are build/validation results for root.img, not hardware boot results.

### 9.4 QEMU `virt` control evidence (not RV2 hardware)

All runs use the `virt` QEMU machine with a patched DTB initrd range and the
kernel loaded at `0x80200000`; `qemu-system-riscv64` is 11.1.2 with OpenSBI
1.8.1. Raw logs are in `target/gates/orangepi-rv2/a3-final/`.

| Run | Result |
|---|---|
| `gates/riscv64/boot-smoke.sh` twice | PASS both, rc=0; legacy self-check lines and `PCIe ECAM ok nvme=absent`; `qemu-legacy-1/`, `qemu-legacy-2/` |
| `cargo xtask qemu --arch riscv64 --config virt_user` | pass, rc=0; boots `/init` rhello from bootfs.paq, prints hello/heap/hashmap/stderr, exits status 0 (`qemu-virt-user.log`) |
| bootfs `rhello` paq | pass, rc=0; userland exit status 0 (`qemu-bootfs-rhello.log`) |
| `ls` paq (devroot root) | pass, rc=0; lists `bin`, `dev`, `proc`, `tmp`, etc. (`qemu-ls.log`) |
| `cat` paq with DTB bootarg `/hello.txt` | pass, rc=0; prints `hello from the devroot` (`qemu-cat.log`) |
| `thrtest` paq | pass, rc=0; **PASS 25 checks**, including join-kill, exit-ends-threads, abort-ends-threads (`qemu-thrtest.log`); log count 25 `thrtest: ok` |
| `proctest` paq | runs 7 process checks (spawn-piped, inherited stdio, env-clear, reverse order, try-wait-and-kill, kill-at-once, grandchild) then fails `status-to-a-file: create /tmp/proctest-status-out: namec: device has no create (os error 3)`; QEMU rc=0, userland exit status=1 (`qemu-proctest.log`) |
| actual `install.paq` | boots `/riscv64/init` -> `init: starting /bin/rc` -> gen-0000 routing -> serial TUI `Plan r9 installer [riscv64] step 1/9: 1. Welcome & reset warning` (`qemu-install-real.log`, timeout 124 expected while waiting at UI) |
| actual `install.paq` input | with tab after UI startup, advances to `step 2/9: 2. Node identity & domain topology`; `q` prints `aborted: installer quit`, then init restarts rc (`qemu-install-input3.log`; timeout expected) |
| direct `inst` as `/init` | tab advances to step 2/9; `q` exits userland status 0 (`qemu-inst-direct-input.log`) |

The direct `inst` run and the actual `install.paq` run are QEMU control
evidence only. They prove the RISC-V userland, devroot, console input, TUI
rendering, and gen-0000 routing paths work; they do not prove RV2 serial,
SD, `#S`, installer apply, or reboot behavior.

### 9.5 Host verification and controls

Fresh runs (logs in `target/gates/orangepi-rv2/a3-final/`):

| Command | Result |
|---|---|
| `cargo test -p drivers` | **823 passed**, rc=0 |
| `cargo test -p riscv64 --bins --target aarch64-apple-darwin` | **53 passed**, rc=0 |
| `cargo test --manifest-path sys/src/lib/r9-pkgstore/Cargo.toml` | **10 passed**, rc=0 (pre-existing `MissingPackage discover` fixed) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml` | **148 passed**, rc=0 (short `/tmp` fixture paths and rio appearance leaves fixed) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml` | **176 passed**, rc=0 (stale rio assertion fixed) |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` | **232 passed**, rc=0 |
| `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` | **21 passed**, rc=0 |
| `cargo test -p venti` | **83 passed**, rc=0 |
| `cargo test -p fossil` | **58 passed**, rc=0 |
| `cargo xtask check` | rc=0 (`xtask-check.log`; includes multicall check) |
| `cargo xtask test` | rc=0 (`xtask-test.log`) |
| `cargo xtask clippy --arch riscv64 --config orangepi_rv2` | rc=0 (`clippy-riscv-rv2.log`; pre-existing warnings only) |
| `cargo xtask clippy --arch riscv64 --config virt` | rc=0 (`clippy-riscv-virt.log`) |
| `cargo clippy -p drivers --all-targets` | rc=0 (`clippy-drivers.log`; pre-existing warnings) |
| `cargo clippy -p xtask --all-targets` | rc=0 (`clippy-xtask.log`; pre-existing warnings) |
| `cargo clippy -p riscv64 --all-targets --target aarch64-apple-darwin` | rc=0 (`clippy-riscv-host.log`) |
| `nix flake check --no-build` | rc=0 (`flake-check.log`) |

Control notes:

- `r9-pkgstore` `MissingPackage discover` was fixed by updating the test
  fixture index to include the standalone authority package set; the full
  suite now passes.
- `inst` tests now use short `/tmp` fixture paths instead of macOS `TMPDIR`
  paths above the 96-byte exec arg ceiling (`tests/cli.rs`, `tests/wizard.rs`).
- `r9-rebuild` `installer_routing` now accepts the current rcx/rio routing
  text; full suite passes.
- Two additional stale assertions were exposed on the merged main tip and
  fixed so baseline commands pass: `inst` desktop editing for the new
  `theme.{window,menu,scrollbar}` geometry leaves (`9604d50b`), and the xtask
  boot-startup test's V3D render call now matching `render_damaged`
  (`dbd902ca`). The timer duplicate stub and undocumented unsafe blocks were
  fixed in `333e742c` for host all-target clippy.
- Earlier A1/A2/A3 repeated-run logs under the evidence root (`a1-*`,
  `a2-*`, `a3-*`, `final-*`) record the pre-userland checkpoint; the
  `a3-final/` logs supersede them for the new userland/image work.

### 9.6 Remaining gaps and blockers

- **Physical A1/A2/A3 acceptance is not met.** No RV2 serial boot, vendor
  boot/FDT capture, two consecutive RV2 boots, SD initialization, `#S`
  geometry comparison, or SD-booted installer has been observed. The RV2
  board/UART/SD are unavailable in this venue.
- **Firmware packaging and board DTB supply remain unimplemented.** FSBL/
  OpenSBI/U-Boot image assembly, board-specific firmware/reserved extents,
  and the RV2 DTB delivery path are documented/parsed as board facts but not
  packaged. No SPI NOR image or vendor-firmware path was written or tested.
- **Writable root/ramfs is missing.** `devroot` is a read-only paqfs tree;
  `proctest` therefore fails its `/tmp` create check, and installer staging/
  apply on a live initrd root has not been exercised. `q` from the installer
  returns to rc because init restarts its shell.
- **Installer apply/reboot/recovery not validated.** The TUI boots and pages
  advance, but factory-reset, Fossil/Venti formatting, same-SD preservation,
  package staging, installed-generation reboot, and gen-0000 recovery were
  not run on RV2 or against real media.
- **`#S` remains hardware-unverified.** The read-only RV2 SD driver and
  namec/devsd path compile and have host tests, but no SD reads or userland
  `#S` operations were observed on a card. Writes/flush/discard remain
  deliberately refused.
- **NVMe remains disabled** and the read-only QEMU probe is excluded on RV2;
  no K1 PCIe/PHY/NVMe hardware work was attempted.
- Full RISC-V libstd parity beyond the exercised programs (including writable
  filesystems, networking, mounts/imports, and complete signal/note handler
  coverage) is not claimed.

## 10. Next decision / required hardware checkpoint

The host/QEMU A1–A3 foundation is at a clean, buildable checkpoint with the
userland, syscall, paqfs and Nix image prerequisites in place. The next
acceptance step is physical RV2 bring-up: attach the board through the 3.3 V
UART at 115200 8N1 with a sacrificial microSD, capture the A0.3 U-Boot/FDT/
storage inventory, then run the two-boot A1 serial checkpoint and A2 read-only
`#S`/SD checkpoint. Do not claim RV2 readiness or run destructive media tests
until those captures exist. No physical media was modified during this work.

---

## 11. A/B closure continuation — writable `/tmp`, staging, firmware and extent packaging (2026-12-24)

- **Venue:** macOS arm64 (`aarch64-apple-darwin`), Nix 2.35.6 on an
  aarch64-darwin host with the configured remote aarch64-linux builder,
  QEMU 11.1.2 `virt` with OpenSBI 1.8.1. Host, cross-build/Nix, and QEMU
  evidence are separated below.
- **Hardware state:** still **no physical Orange Pi RV2, 3.3 V UART,
  sacrificial microSD, vendor SD, or NVMe attached**. No physical RV2
  result is claimed. No destructive physical operation, SPI NOR write,
  vendor-card write, or NVMe LBA-0 write was performed.
- **Branch/worktree:** `feat/rv2-platform` in
  `/Users/neilskinner/code/r9-wt-rv2-platform` (continuation of the
  A1–A3 worktree). All new logs are under the untracked evidence tree
  `target/gates/orangepi-rv2/`.

### 11.1 Track B — writable `/tmp` via existing Rust `ramfs`

- `sys/src/libstd_r9/examples/boot/src/lib.rs`:
  - `BootOps::start_ramfs(objtype, mountpoint)` added and called by
    `boot()` after the root binds, time and swap start, before `init`.
  - `SystemBoot::start_ramfs` looks for `/{objtype}/bin/ramfs`,
    `/bin/ramfs`, then `/boot/ramfs`, and runs `ramfs -S tmp -m /tmp`.
    The `-S tmp` posting is mounted at `/tmp` in the boot namespace and
    posted as `#s/tmp` for a fresh namespace to re-mount.
- `riscv64/src/main.rs` boot selection now prefers `/boot/boot` (the
  initrd installer medium's boot program), then `/init`,
  `/riscv64/bin/init`, `/riscv64/init`; minimal bootfs images retain
  their direct `/init` entry.
- Namespace fixtures for aarch64, x86_64 and riscv64 plus
  `xtask/fixtures/desktop/namespace.root-disk` add
  `mount -c #s/tmp /tmp`; the RV2 fixture re-mounts `#s/boot /root` and
  `bind -a /root /` as well.
- `riscv64/src/pagealloc.rs` exposes `frame_counts()`; `riscv64/src/main.rs`
  installs `#c/swap` snapshot hooks so `/dev/swap` reports real managed
  frame counters instead of zero. `inst/src/remote_pkg.rs` parses that
  text (`parse_swap_free_bytes`) and probes `/dev/swap` or `#c/swap`
  before falling back to `df`; focused host tests cover the parser.
- `riscv64/src/exec.rs` reloads `satp` (`vm::activate(new_root)`) after
  installing the new exec address space. This fixes the child process
  fault seen when a freshly exec'd program ran before timer preemption
  switched address spaces (`cause=12`, `sepc=0x2000000000` in the
  earlier QEMU probe).
- `xtask/manifests/riscv64/install.toml` adds `/boot/{boot,paqfs,fossilsrv}`,
  `/lib/writeprobe.rc`, and `/riscv64/bin/{echo,mkdir,mv,rm,cp,dd,grep}`
  (all backed by already-built std ELFs); the rebuilt installer archive
  is 66 members.
- `xtask/fixtures/root/build/riscv64/root-tree/lib/writeprobe.rc` exercises
  mount/create/write/readback/truncate/mkdir/rename/second-process/union
  create/remove/fresh-ramfs/`/tmp/inst-stage`/`#c/swap` free-space.

QEMU `virt` control evidence (not RV2 hardware):
`target/gates/orangepi-rv2/install-staging.log` and the earlier
`install-writeprobe.log` record `boot.paq` -> `/boot/boot` -> init ->
installer TUI -> `q` -> `rc /lib/writeprobe.rc`; all 13 probe markers
report `WP-OK` and `WP-DONE`, including
`WP-OK inst-stage` and `WP-OK free-space`.

### 11.2 Track B — validated live installer staging

- Added `rv2_live_staging_failures_leave_media_unchanged_and_secrets_absent`
  in `inst/tests/factory_flow.rs`. It exercises a RISC-V `WizardCore`
  against a synthetic target media file:
  - RV2 dry-run staging writes `hardware.nix` and `configuration.nix`
    into the stage directory, emits `OK sysname=desk arch=riscv64 digest=...`,
    leaves no password/secret markers, creates no `adm/mesh`, and never
    invokes `r9-rebuild`.
  - Signed `remote_pkg::stage_packages` for `PkgArch::Riscv64` stages and
    independently verifies the fixture closure without touching media or
    invoking the destructive command.
  - A wrong trust key fails signature verification before any destructive
    command; no `pkgs.verified`/`pkgs.idx` is produced and media bytes
    remain identical.
  - `StageOptions::with_free_bytes(0)` fails capacity preflight before
    copying a blob; media bytes remain identical and no destructive
    command runs.
- Live QEMU staging (`target/gates/orangepi-rv2/install-staging.log`):
  after the writeprobe, the actual RV2 initrd executed
  `/bin/inst --dry-run --non-interactive --stage-dir /tmp/inst-stage
  --sysname rv2-test --domain test.r9 --topology 1b --arch riscv64
  --diskless` and printed
  `OK sysname=rv2-test arch=riscv64 digest=4934fed... stage=/tmp/inst-stage`
  followed by `dry-run: staged /tmp/inst-stage/hardware.nix and
  /tmp/inst-stage/configuration.nix; r9-rebuild not invoked`.
- **Limit exposed honestly:** the same run printed warnings that
  `mesh-authority`, `mesh-discover`, `cpu`, `cpu-migration` and
  `programs-git` are not supported on `riscv64` hardware. The installer
  catalog's `ALL_ARCHES` and packaged service closure are not yet
  expanded for those RV2 services; only the writable `/tmp`, stage
  files, and signed package-staging path are validated here. Full RV2
  factory apply/reboot/recovery is still blocked, not claimed.

### 11.3 Track A — RV2 firmware, DTB and board-reserved extents

- `nix/firmware/orangepi-rv2.nix` now pins and builds the complete
  vendor-compatible chain:
  - SpacemiT U-Boot/FSBL archive `3b5dc97b...`
    SHA-256 `73721a97...6592` -> `FSBL.bin` (217,568 B),
    `bootinfo_sd.bin` (80 B), `u-boot.itb` (2,052,038 B),
    `u-boot-env-default.bin` (16,384 B).
  - SpacemiT OpenSBI `fe3b1fbb...`
    SHA-256 `c84da810...d163b7` -> `fw_dynamic.bin` (266,064 B),
    `fw_dynamic.itb` (266,823 B).
  - Mainline Linux DTS commit `19ccdec1...`, eight raw files pinned by
    SHA-256, patched by `nix/firmware/k1-orangepi-rv2-r9.patch` for the
    8 GiB RV2 RAM banks (`0x0+0x80000000` and
    `0x1_0000_0000+0x1_8000_0000`) and the 2 MiB OpenSBI reserved range;
    built DTB is 35,661 B with SHA-256
    `bda37d58b1b6da8174b710435f76061558582f99a8ae414c720728660db75a1e`,
    byte-identical to committed `riscv64/lib/k1-orangepi-rv2.dtb`.
  - Cross-build uses `pkgsCross.riscv64` with the configured Linux
    builder; build fixes found while validating: OpenSBI needs
    `PLATFORM_DEFCONFIG=k1_defconfig`, `-std=gnu11` plus
    `-Wno-error=maybe-uninitialized` for GCC 16, `mkimage` (`ubootTools`)
    and shebang patching; U-Boot needs target `dtc` in PATH and host
    `cc`. License/notice files are committed under `firmware/rv2/` and
    recorded in `THIRD_PARTY_LICENSES.md`.
- `nix/hardware/boards/orangepi-rv2-extents.manifest` is the single
  layout source shared by Nix and Rust (`r9-rebuild` embeds it with
  `include_str!`). The built firmware sizes required correcting the
  initially assumed OpenSBI/UBoot extents: OpenSBI is now
  `0x100000+0x080000` (512 KiB, 4 KiB aligned to `0x40000`) and U-Boot
  moves to `0x180000+0x200000` (ends `0x380000`); FSBL primary/backup,
  env, bootinfo, `9fat` (`0x400000+0x08000000`), `gen-0000`
  (`0x8400000+0x04000000`) and mutable `r9nvram` (`0xc400000+0x400000`)
  remain as validated in the manifest. GPT names are `fsbl`, `env`,
  `fsbl_1`, `opensbi`, `uboot`, `bootfs`, `gen-0000`, `r9nvram`.
- `r9-rebuild/src/extents.rs` parses/validates the manifest;
  `r9-rebuild/src/gpt.rs` writes primary/backup GPT and a protective MBR
  while preserving bootinfo at offset 0; `partition.rs` adds
  manifest-aware planning, validation and `wipe_disk_preserving`;
  `factory.rs` routes RISC-V same-SD apply through those helpers so
  every preserved manifest extent is byte-for-byte untouched and named
  GPT entries survive. `riscv64/src/platform/orangepi_rv2/sd.rs` reads
  the primary GPT on SD init; `port/src/devsd.rs` registers all named
  GPT partitions on `#S`. Host tests cover parsing, overlap/alignment
  rejection, GPT headers/CRC, preservation, and `#S` registration.
- `nix/hardware/boards/orangepi-rv2.nix` sets
  `hardware.dtb = "/boot/spacemit/k1-orangepi-rv2.dtb"`.
  `nix/launch/image.nix` stages the pinned DTB at that path for every
  riscv64 image, checks it byte-for-byte against the firmware derivation,
  and records `"dtb"` in `meta.json`. `sourcePath` now includes the
  extent manifest needed by `r9-rebuild`'s `include_str!`.
- `flake.nix` exports `packages.<system>.orangepi-rv2-dtb` and
  `orangepi-rv2-firmware`; the latter is built with the Linux
  `pkgsCross.riscv64` builder and the complete firmware derivation built
  successfully in this venue.
- `scripts/rv2_sd_image.py` builds a deterministic 512-byte-sector GPT
  SD image from the manifest, firmware output, flat r9 kernel binary and
  paqfs installer initrd: FAT32 boot and gen-0000 partitions with LFN
  entries, FIT (`Image.itb`) containing flat kernel + DTB + initrd,
  vendor U-Boot `env_k1-x.txt` (`product_name=k1-orangepi-rv2`,
  `knl_name=Image.itb`, `dtb_name=k1-orangepi-rv2.dtb`,
  `ramdisk_name=r9-install.paq` and an explicit `boot_kernel` raw-initrd
  load path), `boot.cfg` hash/reference checks, DTB identity checks,
  extents readback and preserved-region validation. It rejects ELF input
  as `--kernel-flat`.
- `scripts/mk-rv2-sdcard.sh` wraps the builder with optional firmware,
  kernel and initrd defaults; `--flash DEVICE` requires an exact matching
  `--confirm-device DEVICE` and refuses primary/root media. It was not
  run against any device.
- `scripts/test_rv2_sd_image.py` host tests cover manifest extents,
  FAT32 boot-sector/file layout, GPT CRC/entries, and overlap rejection.

Host/Nix/QEMU evidence for this continuation is recorded in
`target/gates/orangepi-rv2/ab-final/` (repeat-1 and repeat-2 logs) and
`target/gates/orangepi-rv2/`:
- `nix build --no-link --print-out-paths
  'path:.#packages.aarch64-darwin.orangepi-rv2-dtb'` — PASS; built DTB
  SHA-256 matches committed `bda37d58...5a1e` byte-for-byte.
- `nix build --no-link --print-out-paths
  'path:.#packages.aarch64-darwin.orangepi-rv2-firmware'` — PASS; all
  firmware artifacts present.
- `scripts/mk-rv2-sdcard.sh` (using the built firmware, flat RV2 kernel
  and `target/images/riscv64/install.paq`) produced deterministic 256 MiB
  GPT/FAT images in two consecutive runs with identical SHA-256
  `9ea1a485...c4ea3`; reports have all `checks` true
  (`bootConfigReferences`, `dtbIdentity`, `extents`, `filesPresent`,
  `flatKernel`, `preservedExtentsInitialized`, `vendorEnvReferences`)
  and `dtbSha256=bda37d58...5a1e`. An ad-hoc 512 MiB run produced
  `ea292845...97f3`. `fsck.fat -n` on the extracted 9fat and gen-0000
  FAT32 partitions reports clean filesystems (`fsck_rc=0`,
  `rv2-sd-fsck.log`).
- `python3 -m unittest scripts/test_rv2_sd_image.py` — 4 passed (twice).
- All host test, clippy, RISC-V cross-build, xtask check/test, Nix
  flake/parity and QEMU repeat-2 logs are collected under
  `target/gates/orangepi-rv2/ab-final/`; exact results are summarized in
  §12 below.

### 11.4 Remaining blockers (no hardware success claimed)

- **Physical RV2 A0/A1/A2/A3 and B3 checks remain blocked.** On this
  macOS venue `ls /dev/ttyUSB* /dev/ttyACM* /dev/serial/by-id/*` finds no
  UART, and no RV2 board or sacrificial SD is attached. The vendor SD
  was never read or written; SPI NOR and NVMe were never touched.
  Therefore there is no physical RV2 serial log, no vendor boot/FDT
  capture, no SD initialization, no same-SD apply, no installed-generation
  reboot, and no gen-0000 recovery proof. The manifest comments still
  require the A0 vendor FDT capture to confirm or amend the RAM/OpenSBI/
  firmware extents before a physical boot claim.
- **Full RV2 installer apply is not yet claimed.** The QEMU live staging
  run warns that several service contributors are not supported on
  `riscv64` by the installer catalog; `inst` can write and package-stage
  the RV2 base configuration into `/tmp/inst-stage`, but full service
  selection/factory-reset/reboot/recovery remains for follow-up work
  and hardware validation.
- **Firmware boot on silicon is unverified.** The Nix-built FSBL,
  OpenSBI, U-Boot, env and DTB are packaged and host-checked, but no
  vendor boot contract capture or RV2 power-on test was possible.
- No physical destructive tests were run; the owner must explicitly
  approve the exact sacrificial device and test before any flashing.

## 12. Repeat-2 gate results (2026-12-24)

All raw logs are under `target/gates/orangepi-rv2/ab-final/`; each
command was run twice unless noted. A `.rc` file accompanies each log
with `0` for success.

### Host and Nix

| Gate | Result (run 1 / run 2) |
|---|---|
| `cargo test --manifest-path sys/src/libstd_r9/examples/boot/Cargo.toml` | 12 passed / 12 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/ramfs/Cargo.toml` | 28 passed / 28 passed |
| `cargo test -p port --lib devsd_tests` | 24 passed / 24 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml` | 150 passed / 150 passed (includes the new RV2 staging test) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml` | 182 passed / 182 passed |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` | 232 passed / 232 passed |
| `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` | 21 passed / 21 passed |
| `cargo test -p riscv64 --bins --target aarch64-apple-darwin` | 54 passed / 54 passed |
| `python3 -m unittest scripts/test_rv2_sd_image.py` | 4 passed / 4 passed |
| `cargo xtask check` | rc=0 / rc=0 |
| `cargo xtask test` | 5468 passed / 5468 passed after clean sequential rerun |
| `nix flake check --no-build` | rc=0 / rc=0 (after new files were committed/tracked) |
| `nix build .#packages.aarch64-darwin.orangepi-rv2-dtb` | rc=0 / rc=0; DTB hash matches committed file |
| `nix build .#packages.aarch64-darwin.orangepi-rv2-firmware` | rc=0 / rc=0; all firmware files present |
| `r9Image` RV2 `bootstrap=true`, `installerMode="tiny"`, `baseManifest="bootfs"` | rc=0; `root.img` 1 GiB, `meta.json` has `"dtb": "/boot/spacemit/k1-orangepi-rv2.dtb"` and `installerGeneration: "gen-0000"` |

Transient-load note: a concurrent run of `cargo xtask test` during the
Nix `r9Image` compile hit the unrelated timing-sensitive
`port/src/qlock.rs::tests::contenders_park_and_every_increment_lands`
assertion (`some contender parked`); the isolated rerun and both clean
sequential `cargo xtask test` runs completed with 5468 passed / 0
failed each. No qlock code was changed.

### RISC-V builds, QEMU and packaging

| Gate | Result (run 1 / run 2) |
|---|---|
| `cargo xtask build --arch riscv64 --config orangepi_rv2` | rc=0 / rc=0 |
| `cargo xtask dist --arch riscv64 --config orangepi_rv2` | rc=0 / rc=0 |
| `cargo xtask build --arch riscv64 --config virt` | rc=0 / rc=0 |
| `cargo xtask image --arch riscv64 --image install` | rc=0 / rc=0 (66 members) |
| `gates/riscv64/boot-smoke.sh` | PASS / PASS (QEMU virt legacy self-check) |
| QEMU install.paq -> writeprobe + live `inst --dry-run` | PASS / PASS (all 13 `WP-OK` markers and `WP-DONE`; `OK sysname=rv2-test arch=riscv64 digest=4934fed...`; `dry-run: staged ...; r9-rebuild not invoked`) |
| `scripts/mk-rv2-sdcard.sh` real firmware + flat RV2 kernel + install.paq | rc=0 / rc=0; identical image SHA-256 `9ea1a485...c4ea3`; all report checks true; extracted 9fat and gen-0000 `fsck.fat -n` clean |
| `cargo xtask clippy --arch riscv64 --config orangepi_rv2` / `virt` | rc=0 / rc=0 (pre-existing warnings only) |
| `cargo clippy -p drivers --all-targets` / `-p xtask --all-targets` / `-p riscv64 --all-targets --target aarch64-apple-darwin` | rc=0 / rc=0 / rc=0 (pre-existing warnings only) |

### Physical venue check (blocker, not success)

`target/gates/orangepi-rv2/ab-final/physical-check-1.log` and
`physical-check-2.log` are identical host captures showing:
`/dev/ttyUSB*`, `/dev/ttyACM*`, `/dev/serial/by-id/*`, `/dev/sd*`, and
`/dev/mmcblk*` are absent; `lsusb` is not installed; only the host's
internal `disk0`/APFS volumes are present. These are records of the
physical blocker, **not** physical RV2 test results. The two required
physical checks could not be run because no RV2, UART or sacrificial SD
exists in this venue.
