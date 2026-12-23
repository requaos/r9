# Orange Pi RV2 serial-platform execution record (A1–A3 checkpoint)

- **Checkpoint date:** 2026-12-23
- **Worktree / branch:** `/Users/neilskinner/code/r9-wt-rv2-platform`, `feat/rv2-platform`
- **Baseline:** `main` at `c0c0f7c3dd8dd66a297e404bb30b3bc0a0b981b8`
- **Plan baseline in document:** `82fdc5d4`; drift is five commits:
  `2b0a458d` (GPUI glyph), `e50ce7a7` (inst glyph masks), `46cedab2`
  (installer image staging), `23c2ae00` (RV2 installer plan), `c0c0f7c3`
  (RV2 PowerVR plan).
- **Hardware state:** no live board connected / unboxed by owner request. **No
  physical RV2 result is claimed.** All evidence below is host-only, RISC-V
  cross-build/compile-test, or QEMU `virt` control evidence. Raw logs are under
  untracked `target/gates/orangepi-rv2/`.

## 1. Baseline and drift re-grounding

- The storage-installer plan was written against `82fdc5d4`; re-grounding found
  the A0–A3 prerequisites still absent:
  - `riscv64/src/platform/mod.rs` selected only `nezha` and `virt`; no
    `orangepi_rv2` platform, config, or RV2 DTB feed existed.
  - `riscv64/src/main.rs` was a smoke-and-shutdown harness; `riscv64/src/syscall.rs`
    implemented only `EXITS`, `SLEEP`, `RFORK`, and `AWAIT`, with no
    open/read/write/close, process/FD lifetime, `segattach_fd`/`segdetach`, or
    blocking fence-wait ABI.
  - `riscv64/src/platform/virt/nvme.rs` performed a write/flush/read check on
    LBA 0. This was a safety issue before any NVMe bring-up.
  - `nix/hardware/boards/orangepi-rv2.nix` existed, but defaulted NVMe enabled
    and had no `riscv64` schema/Nix/image/package-store support.
  - `nix/modules/r9-node-options.nix` rejected `riscv64`; `nixcfg`
    `normalize_arch`/`Arch` had only x86_64 and aarch64; `r9-pkgstore` had only
    `amd64`/`arm64`; `r9-rebuild`/`inst` had x86_64/aarch64-only maps and
    `arch_from_cputype` rejected riscv64.
  - `nix/launch/image.nix` had only aarch64/x86_64 `archInfo` and kernel
    profile mapping.
- Baseline controls (no weakening or hiding):
  - `cargo test --manifest-path sys/src/lib/r9-pkgstore/Cargo.toml` fails
    `resolution_is_deterministic_and_emits_lock_manifest_and_gc_roots` with
    `MissingPackage discover` on the unmodified main checkout as well as this
    branch (pre-existing fixture/index mismatch); the new RISC-V pkgstore test
    is separate and passes. Log: `a3-pkgstore-test.log`.
  - `cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml`
    default TMPDIR on this macOS host fails two CLI tests because temp paths
    exceed the 96-byte argv cap (`a3-inst-all.log`); with
    `TMPDIR=/tmp/r9-tmp` all inst tests pass (`a3-inst-all-tmpdir.log`).
  - `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml`
    `--lib` and `--test lb2` pass; the full suite has a pre-existing
    `installer_routing` fixture assertion failure (`a3-rebuild-all.log`),
    reproduced identically on main (`a3-rebuild-instrument-control.log`).
  - `cargo fmt --all --check` fails on pre-existing unrelated files; new files
    are rustfmt-clean.

## 2. A0 safety prerequisite completed

- Replaced the RISC-V NVMe write/flush/read verification with a **read-only**
  probe:
  - `riscv64/src/platform/virt/nvme.rs`: after controller/namespace identify,
    only `ctrl.read(1, 0, 1)` and a bounded buffer read are issued; no write,
    flush, trim, or LBA 0 alteration.
  - `riscv64/src/main.rs`: reports `readonly=...`; the RV2 platform path does
    not run the QEMU ECAM NVMe probe at all (`not(platform = "orangepi_rv2")`),
    and board Nix defaults now set `storage.nvme.enable = lib.mkDefault false`.
  - QEMU `virt` boot-smoke control passes with NVMe absent:
    `gates/riscv64/boot-smoke.sh` → `riscv64: PCIe ECAM ok nvme=absent`,
    `riscv64: boot smoke complete` (`qemu-virt-smoke.log`). This is QEMU
    control evidence only, not RV2 evidence.

## 3. Phase A1 — RV2 platform/serial foundation (host-build complete)

Added `riscv64/src/platform/orangepi_rv2/`:

- `board.rs` — K1 board facts: UART0 `0xD401_7000` (256 B, PLIC IRQ 42,
  `reg-shift=2`, `reg-io-width=4`), PLIC `0xE000_0000` (ndev 159), 24 MHz
  timebase, 64-byte cache block, 2 GiB DMA limit; FDT parsing for target board
  compatible (`xunlong,orangepi-rv2`/`spacemit,k1`), multi-bank RAM,
  `/reserved-memory`, CPU IDs/extensions, PLIC, UART properties; explicit
  `requires_low_2g_dma() = true`, `mmio_probe_addr() = UART0_BASE`.
- `devcons.rs` — XScale/PXA 16550 console over 32-bit `reg-shift=2` MMIO via
  `drivers::uart16550` (`UartKind::XScalePxa`), 115,200 baud, `IER_UUE`
  preserved, RX IRQ drain/echo and RX byte counter; refuses mismatched DTB
  shift/width rather than silently driving the wrong width.
- `memmap.rs` — Sv39 identity map (32 GiB device window with cacheable RAM
  overlays, W^X kernel image sections) for RV2; no QEMU virt PCI windows.
- `plic.rs` — K1 PLIC init/secondary/claim path using `drivers::plic` and
  UART IRQ 42.
- `mod.rs` — explicit platform selection, board identity check, PLIC/timer/
  console clock init, serial evidence prints (platform/UART/IRQ/shift/width,
  PLIC base/ndev, DMI memory ranges, reserved ranges, low-2 GiB DMA mandatory),
  `devices_init` hook for A2.
- `riscv64/lib/config_orangepi_rv2.toml` — `platform = "orangepi_rv2"`,
  features `board-orangepi-rv2`, dev `["sd"]`.
- `riscv64/src/platform/mod.rs`, `riscv64/Cargo.toml`, root `Cargo.toml` —
  explicit `platform = "orangepi_rv2"` cfg support; virt selection no longer
  falls through when RV2 is selected.
- `riscv64/src/timer.rs` — uses selected platform board facts.
- `riscv64/src/dma.rs` — added `select_window_for_policy(..., require_low_2g)`
  and a host test proving above-2-GiB fallback is rejected when required; main
  uses the policy for `orangepi_rv2` and shuts down rather than falling back to
  unreachable DMA.
- `riscv64/src/main.rs` — platform-aware MMIO VMM probe address, mandatory
  low-2GiB DMA enforcement, RV2 `devices_init` call, NVMe QEMU probe excluded
  on RV2.

Host tests in `board.rs` build a synthetic FDT and verify two-bank RAM,
reserved-memory, eight CPUs, `svpbmt`/`sstc`, PLIC 159, UART base/IRQ/shift/
width, default fallback facts, and rejection of a non-K1 board. A1 host tests
passed (`a1-a2-host-test.log`); `cargo xtask build --arch riscv64 --config
orangepi_rv2` passed (`a1-build.log`, `a2-build.log`) and
`cargo xtask build --arch riscv64 --config virt` still passes
(`a0-virt-build.log`).

**Not claimed:** no RV2 serial boot, no hardware UART/FDT capture, no PLIC/timer
hardware evidence. Requires the physical RV2.

## 4. Phase A2 — K1 SDHCI and read-only `#S` foundation (host-build complete)

- `drivers/src/storage/sd_card.rs` + `sd_card_tests.rs` — portable SD card
  bring-up over `drivers::sdhci`: reset, 3.3 V power, init/run clock divider,
  CMD0/CMD8, ACMD41 polling with bounded timeout, CID/CMD3 RCA, CSD v2 sector
  decode, CMD7/CMD16, 4-bit switch with 1-bit fallback, CMD18 MBR read with
  fallback; mock-card tests cover success, timeout, CSD decode bounds,
  CMD6 fallback, read failure. (`drivers` test suite: 656 passed.)
- `riscv64/src/platform/orangepi_rv2/sd.rs` — K1 SDHCI0 at `0xD428_0000`,
  PLIC IRQ 99, GPIO 80 active-low card detect, `K1SdhciRegs` with strict
  8/16/32-bit MMIO widths (`HOST_CONTROL2` at `0x3E` is only accessed as
  16-bit), APMU/MPMU/APBS SDH0 clock/reset sequence (source-grounded in K1
  CCU/reset definitions), timer-backed delay, synchronous read-only `#S`
  driver publication over `port::devsd` and MBR partition registration.
  **Writes, flush, and discard are explicitly refused** (`request_policy`
  returns errors and a host test asserts this) until read-only hardware
  evidence is captured.
- `nix/hardware/boards/orangepi-rv2.nix` — `storage.nvme.enable = false`
  default; SDHCI remains enabled.
- Host tests verify board clock/IRQ constants, active-low card detect, divider
  math (400 kHz / 25 MHz targets), and read-only request refusal; all pass in
  `a1-a2-host-test.log`.

**Not claimed:** no SD card initialization, block read, #S user namespace,
partition, or write evidence on RV2. Pinctrl/SDHCI calibration and the exact
clock sequence are reference-derived and unverified on silicon. `#S` userland
file/mapping syscalls are still absent in `riscv64/src/syscall.rs` (A3
blocker); publishing the driver table is not the same as a user-accessible
`#S` namespace.

## 5. Phase A3 — canonical RISC-V architecture naming and kernel/image prep (host-complete subset)

Implemented the architecture naming contract across the requested layers:

- **Chosen conventions (recorded):**
  - `system.arch = "riscv64"`; no aliases accepted in schema except exact
    `riscv64` (unlike x86_64/aarch64 aliases).
  - `objtype = "riscv64"` (canonical directory under `sw/`, `bin/`, package
    manifests); `PkgArch::Riscv64` serializes as `riscv64`.
  - kernel target triple `riscv64gc-unknown-none-elf`, xtask arch name
    `riscv64`, build config `orangepi_rv2`, kernel ELF `kernel-riscv64.elf`.
  - default RV2 loader firmware `"opensbi"` (new enum value in Rust/Nix
    schema); default RV2 kernel profile `"orangepi_rv2"`; RV2 platform default
    `"orangepi_rv2"`; RISC-V r9sl kernel path `/boot/linux/Image`.
- **Rust schema/evaluator:** `r9-nixcfg` `normalize_arch`, `Arch::Riscv64`,
  hardware/boot defaults, emitter matches, option-reference generation
  (`docs/r9-nix-options-reference.md` regenerated), tests (`cargo test
  --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` all pass).
- **Nix modules:** `nix/modules/r9-node-options.nix` enum, `nix/lib/hardware.nix`
  normalization, `nix/modules/r9/hardware.nix` default platform,
  `nix/modules/r9/boot-storage.nix` defaults and `opensbi` firmware enum,
  `nix/launch/venue.nix` enum.
- **Package store / rebuild / installer:** `PkgArch::Riscv64` parse/as_str/
  from_node_arch; `r9-rebuild` default/probed arch, `objtype_for`, activation
  dirs, factory preserved `riscv64` root, generation arch tags/kernel name
  (`9rv264`); `inst` wizard hardware probe/defaults/firmware/kernel/platform,
  `remote_pkg` `PkgArch` mapping, widget arch presentation, CLI usage strings.
  New RISC-V pkgstore roundtrip test passes; existing pre-existing pkgstore
  failure recorded above as a control.
- **Nix kernel/profile/image prep:**
  - `flake.nix` `mkKernelFor` now derives riscv64 xtask arch/target triple/
    product/ELF; added `packages.<system>.kernel-orangepi-rv2` (`config =
    "orangepi_rv2"`, ELF `kernel-riscv64.elf`); `nix eval
    .#packages.aarch64-darwin.kernel-orangepi-rv2.name` evaluates.
  - `nix/profiles/orangepi-rv2.nix` added as the canonical riscv64 board
    profile (`spec.arch = riscv64`, `hardware.platform = orangepi_rv2`,
    `boot.kernelProfile = orangepi_rv2`, `boot.loader.firmware = opensbi`,
    paqfs root, minimal package list); Nix `evalR9Node` evaluates these fields.
  - `nix/launch/image.nix` has `riscv64` archInfo (`objtype = riscv64`,
    `xtaskArch = riscv64`) and kernel profile mapping, and now **explicitly
    refuses** RV2 image packaging with a clear A3-pending error rather than
    silently constructing a broken/x86-fallback image.
  - `nix/launch/plan.nix` explicitly rejects riscv64 in the QEMU launcher
    (bare-metal only) rather than mapping it to x86_64.
- `tools/nixcfg-parity` tests pass including `nix flake check --no-build`
  (`a3-parity-test.log`).

**Not completed / blocked in A3:**

- RISC-V userland target spec/linker script and `libstd_r9` PAL (`raw.rs`
  syscall stubs, note handlers, stack/Tos/cyclefreq seeding, executable loader
  and file/mapping syscalls) are not implemented; `riscv64/src/syscall.rs`
  still dispatches only four minimal syscalls and `riscv64/src/main.rs` still
  ends in smoke-and-shutdown (`sbi::shutdown`) rather than entering a real
  userland/installer. This requires substantial RISC-V syscall/exec/PAL work
  and cannot be validated without a bootable RV2 or at least a real r9 RISC-V
  userland test venue.
- RISC-V `r9Image` manifest, FSBL/OpenSBI/U-Boot image packaging,
  board-specific reserved-region map/DTB supply, paqfs initrd, and installer
  boot remain pending because of the userland blocker above.
- NVMe remains disabled in RV2 board defaults and the QEMU NVMe probe is
  excluded on RV2; no NVMe hardware work was attempted.

## 6. Commands and results (current checkpoint)

| Command | Result |
|---|---|
| `cargo xtask build --arch riscv64 --config orangepi_rv2` | passed (build-only; logs `a1-build.log`, `a2-build.log`) |
| `cargo xtask build --arch riscv64 --config virt` | passed; QEMU `virt` boot-smoke control passed with `nvme=absent` (`qemu-virt-smoke.log`) |
| `cargo test -p drivers` | 656 passed (650 baseline + 6 `sd_card` tests); `final-drivers.log` |
| `cargo test -p riscv64 --bins --target aarch64-apple-darwin` | 52 passed (44 baseline + new RV2 board/sd tests); `final-riscv-host.log` |
| `cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` | all passed; `a3-nixcfg-test.log` |
| `cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` | all passed including flake check; `a3-parity-test.log` |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --lib` | 26 passed; `a3-rebuild-test.log` |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml --test lb2` | 17 passed; `a3-rebuild-lb2.log` |
| `TMPDIR=/tmp/r9-tmp cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml` | all passed; `a3-inst-all-tmpdir.log` |
| `cargo test --manifest-path sys/src/lib/r9-pkgstore/Cargo.toml riscv64_architecture` | passed (full pkgstore has pre-existing `MissingPackage discover` control failure) |
| `nix eval .#packages.aarch64-darwin.kernel-orangepi-rv2.name` | `r9-kernel-orangepi-rv2-wip` (flake evaluation only; not built) |
| `nix-instantiate` profile eval | `spec.arch = riscv64`, `hardware.platform = orangepi_rv2`, `boot.kernelProfile = orangepi_rv2`, `boot.loader.firmware = opensbi` |

Final repeated verification (two consecutive runs each, logs under
`target/gates/orangepi-rv2/final-*`):

- `cargo test -p drivers` — passed both runs (656 tests).
- `cargo test -p riscv64 --bins --target aarch64-apple-darwin` — passed both runs (52 tests).
- `cargo xtask build --arch riscv64 --config orangepi_rv2` — passed both runs.
- `cargo xtask build --arch riscv64 --config virt` — passed both runs.
- QEMU `virt` boot-smoke control (`gates/riscv64/boot-smoke.sh`) — passed both runs with `nvme=absent`.
- `r9-nixcfg`, `nixcfg-parity` (including `nix flake check --no-build`), `inst` with short TMPDIR, `r9-rebuild --lib` and `--test lb2` — passed both runs.
- `cargo clippy -p drivers --all-targets`, `-p xtask`, and the RV2 riscv64 kernel clippy leg — exit 0 (no new warnings from RV2/sd code beyond existing baseline warnings).

## 7. Decision / next step

The host-side A1 platform foundation, A2 read-only SDHCI foundation, and A3
canonical architecture/schema/profile/kernel-package plumbing are at a clean,
buildable checkpoint. Physical A1/A2/A3 acceptance checkpoints and the
remaining RISC-V userland/installer work are blocked by (a) no live RV2 board
(owner has not unboxed it) and (b) the missing RISC-V syscall/exec/PAL layer.
Next decision needed: either continue host-side A3 by implementing the RISC-V
syscall/exec/PAL and serial/paqfs image path (large prerequisite, testable
only partially without hardware), or pause here until the RV2 board is
connected for the two-boot A1 serial/FDT checkpoint. No destructive media
operation was performed and no physical claim is made.
