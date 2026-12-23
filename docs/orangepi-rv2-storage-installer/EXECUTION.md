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
