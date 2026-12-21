# Composable Hardware Driver Architecture for Plan r9

## Goal

Keep Plan r9 kernel binaries lean, fast to compile, and composable across an expanding fleet of bare-metal and virtual hardware targets (`virt`, `q35`, `raspi3b`, `raspi4b`, `orangepi5pro`, `orangepi_rv2`, and future boards) without compiling unused drivers into every kernel image.

End state:
1. **Per-driver Cargo features (`default = []`)** ensure a kernel build compiles *only* the drivers selected for its target hardware.
2. **Table-driven FDT and PCIe probe registries** eliminate per-combination `#[cfg]` spaghetti in `board.rs` and let new boards built on existing SoCs boot with minimal or zero new Rust code.
3. **Composable Nix `hardware.*` modules** (modeled after `nixos-hardware`, with 1:1 `r9-nixcfg` / `tools/nixcfg-parity` mirror) let users import a board or SoC module, override individual drivers (`enable = false`), and have Nix compute the exact `kernelFeatures` list passed to `xtask` and Cargo.
4. **Dedicated `#![forbid(unsafe_code)]` `drivers/` workspace crate** cleanly separates portable hardware drivers (`arch -> drivers -> port`) from the Plan 9 kernel core (`port`).

---

## Current Inventory & Dependency Audit

As of `main` (`015620e4`) plus Track 1 in-flight additions, `port/src/` hosts **34 portable hardware driver modules** (all `no_std`, `#[forbid(unsafe_code)]`) that currently compile unconditionally into every architecture kernel (`aarch64`, `x86_64`, `riscv64`):

| Subsystem | Module (`port/src/*.rs`) | Cargo Feature | Internal Feature Dependencies |
| :--- | :--- | :--- | :--- |
| **Virtualization** | `virtio` | `drv-virtio` | *(none after `devsd` decoupling)* |
| **Bus / PCIe** | `dwc_pcie` | `drv-dwc-pcie` | — |
| | `bcm2711_pcie` | `drv-bcm2711-pcie` | — |
| | `bcm2711_bus` | `drv-bcm2711-bus` | — |
| **USB** | `xhci` | `drv-xhci` | — |
| | `usb_hid` | `drv-usb-hid` | `drv-xhci` |
| | `dwc2` | `drv-dwc2` | — |
| **Storage** | `nvme` | `drv-nvme` | — |
| | `sdhci` | `drv-sdhci` | — |
| | `dw_mshc` | `drv-dw-mshc` | — |
| **Network (Wired)** | `dwmac4` | `drv-dwmac4` | — |
| | `yt6801` | `drv-yt6801` | `drv-dwmac4`, `drv-phy-yt8531` |
| | `phy_yt8531` | `drv-phy-yt8531` | — |
| | `k1_emac` | `drv-k1-emac` | — |
| | `bcm_genet` | `drv-bcm-genet` | — |
| | `phy_bcm54213` | `drv-phy-bcm54213` | — |
| **Network (Wireless)** | `ap6256_bt_wpa` | `drv-ap6256-bt-wpa` | — |
| | `brcmfmac` | `drv-brcmfmac` | `drv-ap6256-bt-wpa` |
| **Serial / IRQ** | `uart16550` | `drv-uart16550` | — |
| | `gicv3_its` | `drv-gicv3-its` | — |
| | `plic` | `drv-plic` | — |
| **SoC / Aux / Thermal** | `rk3588_soc` | `drv-rk3588-soc` | — |
| | `rk3588_aux` | `drv-rk3588-aux` | — |
| | `rk3588_thermal_fan` | `drv-rk3588-thermal-fan` | — |
| | `k1_soc` | `drv-k1-soc` | — |
| | `k1_aux` | `drv-k1-aux` | — |
| | `bcm2711_aux` | `drv-bcm2711-aux` | — |
| **Display / GPU / Media** | `simplefb` | `drv-simplefb` | — |
| | `vc4_display` | `drv-vc4-display` | — |
| | `v3d` | `drv-v3d` | — |
| | `bcm2711_hevc` | `drv-bcm2711-hevc` | — |
| | `bcm2711_unicam` | `drv-bcm2711-unicam` | — |
| **Audio** | `es8388` | `drv-es8388` | *(optional `I2cBus` impls gated on `drv-rk3588-aux` / `drv-k1-aux`)* |
| | `bcm2711_audio` | `drv-bcm2711-audio` | — |

### Key Prerequisite Fixes Found During Audit
1. **Decouple `port/src/devsd.rs` from `port/src/virtio.rs`**:
   `devsd.rs` currently imports `BlkReq`, `BLK_MAX_SECTORS`, `BLK_SECTOR`, and `VIRTIO_BLK_T_{IN,OUT,FLUSH,DISCARD}` from `crate::virtio`. Move those transport-neutral block-request types/constants into `port/src/devsd.rs` and re-export them from `virtio.rs` (`pub use crate::devsd::{...};`) so bare-metal boards without VirtIO (`raspi4b`, `orangepi5pro`, `orangepi_rv2`) never need `drv-virtio`.
2. **Gate SoC-specific `I2cBus` impls in `es8388.rs`**:
   Gate `impl<M: rk3588_aux::Mmio32> I2cBus for RkI2c<M>` on `#[cfg(any(test, feature = "drv-rk3588-aux"))]` and `impl<'a, M: k1_aux::Mmio32> I2cBus for K1I2c<'a, M>` on `#[cfg(any(test, feature = "drv-k1-aux"))]` so `drv-es8388` compiles cleanly on either RK3588 or K1 without pulling in the other SoC.
3. **Keep Plan 9 device interfaces in `port/`**:
   `devsd`, `devether`, `devdraw`, `devaudio`, `devgpu`, `devvirtioport`, `devip`, `fdt`, and `mem` are OS subsystem interfaces, not hardware drivers — they stay in `port/`. Every hardware driver only depends *downward* on `port`.

---

## Four-Step Rollout Plan

### Step 1 — Per-Driver Cargo Features, Arch Forwarding & `xtask` Pluggability

**Objective:** Every kernel build compiles only the drivers enabled for its platform/config; `cargo test -p port` continues to compile and test all 34 drivers automatically.

1. **`port/src/devsd.rs` + `port/src/virtio.rs` + `port/src/es8388.rs`**:
   * Decouple `BlkReq` / `BLK_SECTOR` / `BLK_MAX_SECTORS` / `BLK_OP_*` (keep `VIRTIO_BLK_T_*` aliases) into `devsd.rs`.
   * Gate `es8388.rs` SoC `I2cBus` impl blocks on `any(test, feature = "drv-rk3588-aux")` / `any(test, feature = "drv-k1-aux")`.
2. **`port/Cargo.toml` & `port/src/lib.rs`**:
   * Define `[features]` with `default = []`, one `drv-*` feature per hardware driver (encoding internal dependencies like `drv-usb-hid = ["drv-xhci"]`, `drv-brcmfmac = ["drv-ap6256-bt-wpa"]`, `drv-yt6801 = ["drv-dwmac4", "drv-phy-yt8531"]`), plus `all-drivers = [...]` and convenience board bundles:
     * `board-virt = ["drv-virtio", "drv-nvme"]` (or `drv-virtio` base + optional `drv-nvme`)
     * `board-q35 = ["drv-virtio"]`
     * `board-raspi4b = ["drv-bcm2711-aux", "drv-bcm2711-pcie", "drv-bcm2711-bus", "drv-bcm2711-audio", "drv-bcm-genet", "drv-phy-bcm54213", "drv-sdhci", "drv-brcmfmac", "drv-xhci", "drv-usb-hid", "drv-dwc2"]` *(heavy `drv-v3d`, `drv-vc4-display`, `drv-bcm2711-hevc`, `drv-bcm2711-unicam` stay opt-in)*
     * `board-orangepi5pro = ["drv-rk3588-soc", "drv-rk3588-aux", "drv-rk3588-thermal-fan", "drv-gicv3-its", "drv-uart16550", "drv-dwc-pcie", "drv-nvme", "drv-yt6801", "drv-sdhci", "drv-dw-mshc", "drv-brcmfmac", "drv-xhci", "drv-usb-hid", "drv-simplefb", "drv-es8388"]`
     * `board-orangepi-rv2 = ["drv-k1-soc", "drv-k1-aux", "drv-plic", "drv-uart16550", "drv-dwc-pcie", "drv-nvme", "drv-k1-emac", "drv-phy-yt8531", "drv-sdhci", "drv-brcmfmac", "drv-xhci", "drv-usb-hid", "drv-simplefb", "drv-es8388"]`
   * Gate every driver module in `port/src/lib.rs` with `#[cfg(any(test, feature = "drv-<name>"))]`.
3. **Architecture crates (`aarch64/Cargo.toml`, `x86_64/Cargo.toml`, `riscv64/Cargo.toml`)**:
   * Set `port = { path = "../port", default-features = false }`.
   * Forward relevant `drv-*` and `board-*` features (e.g., `drv-xhci = ["port/drv-xhci"]`, `board-raspi4b = ["port/board-raspi4b"]`).
   * Gate per-driver helpers/probers in `aarch64/src/platform/{raspi4b,virt,orangepi5pro}/` and `x86_64/src/platform/q35/` on `#[cfg(feature = "drv-...")]` so disabling an individual driver (e.g. `drv-usb-hid` or `drv-brcmfmac`) compiles cleanly with zero dead-code warnings.
4. **Config TOMLs & `xtask` (`xtask/src/config.rs`, `xtask/src/main.rs`)**:
   * Add `features = ["board-..."]` to every committed `{aarch64,x86_64,riscv64}/lib/config_*.toml`.
   * Add `--features <csv>` and `--no-default-features` (always passed for kernel builds when features are specified) and `--spec <path-to-normalized-spec.json>` CLI flags to `cargo xtask build` / `check` / `clippy`. When `--features` or `--spec` is passed, it overrides (or merges with) `[config].features` in the TOML.
   * Add unit tests in `xtask/src/config.rs` verifying feature CLI override and `normalizedSpec.hardware.kernelFeatures` ingestion.

**Verification Gate for Step 1:**
* `cargo test -p port` passes all driver tests.
* `cargo xtask build --arch aarch64 --config virtshell` compiles with zero BCM2711 / RK3588 / K1 symbols in the ELF (`nm` / `objdump` check).
* `cargo xtask build --arch aarch64 --config raspi4bshell --features drv-bcm2711-aux,drv-sdhci` compiles a stripped headless Pi 4B kernel without Ethernet/Wi-Fi/USB.
* `cargo xtask build --arch x86-64 --config q35desktop` and `cargo xtask check` pass.

---

### Step 2 — Table-Driven FDT & PCIe Driver Probe Registry

**Objective:** Replace hardcoded `init_*()` chains in platform `board.rs` files with declarative, compiled-in FDT and PCIe probe tables so arbitrary subsets of enabled drivers probe cleanly at boot without combinatorial `#[cfg]` branches.

1. **`port/src/driver_registry.rs`** (`#[forbid(unsafe_code)]`, plus `driver_registry_tests.rs`):
   * Define pure, `no_std`, zero-allocation descriptor types:
     ```rust
     #[derive(Clone, Copy, Debug, PartialEq, Eq)]
     pub enum ProbePriority {
         IrqController = 0,
         ClockReset = 1,
         BusController = 2,
         Device = 3,
     }

     pub struct FdtDriver<Ctx> {
         pub name: &'static str,
         pub compatibles: &'static [&'static str],
         pub priority: ProbePriority,
         pub probe: fn(&mut Ctx, &crate::fdt::DeviceTree, usize) -> crate::Result<()>,
     }

     #[derive(Clone, Copy, Debug, PartialEq, Eq)]
     pub struct PciMatch {
         pub vendor: Option<u16>,
         pub device: Option<u16>,
         pub class: Option<u8>,
         pub subclass: Option<u8>,
         pub prog_if: Option<u8>,
     }

     pub struct PciDriver<Ctx, Dev> {
         pub name: &'static str,
         pub matcher: PciMatch,
         pub probe: fn(&mut Ctx, &Dev) -> crate::Result<()>,
     }
     ```
   * Provide deterministic `probe_fdt_table(dt, drivers, ctx) -> ProbeSummary` (walks priorities in order `IrqController -> ClockReset -> BusController -> Device`, matches `compatible` strings against the DTB, skips absent nodes, records tolerant errors per driver without aborting boot) and `probe_pci_table(devices, drivers, ctx) -> ProbeSummary`.
   * Support explicit exclusion/override lists (e.g. kernel cmdline `nodrv=usb_hid,brcmfmac`) so even compiled-in drivers can be disabled at boot time for debugging.
2. **Adopt in `aarch64/src/platform/raspi4b/board.rs`** (and `orangepi5pro/board.rs` if present, plus `riscv64/src/platform/virt/board.rs` / `orangepi_rv2/board.rs`):
   * Build `const FDT_DRIVERS: &[FdtDriver<...>]` and `const PCI_DRIVERS: &[PciDriver<..., ...>]` with one `#[cfg(feature = "drv-...")]` entry per driver.
   * Each probe entry is self-contained: removing a feature drops both the table entry and the driver code cleanly.

**Verification Gate for Step 2:**
* Host unit tests in `port/src/driver_registry_tests.rs` verify priority ordering, compatible matching, PCI vendor/device/class matching, tolerant failure continuation, and `nodrv=` filtering.
* `raspi4b` (and any landed `orangepi5pro`/`virt` board wiring) builds cleanly with both full board bundles and minimal 2-driver subsets.

---

### Step 3 — Composable Nix `hardware.*` Modules + `r9-nixcfg` 1:1 Parity + `flake.nix` Kernel Builder

**Objective:** Expose hardware/driver selection declaratively in Nix and `r9-nixcfg`, ship composable `nix/hardware/*.nix` board/SoC modules, and connect `normalizedSpec.hardware.kernelFeatures` directly to Nix kernel derivations and `xtask`.

1. **Schema Module (1:1 Nix ↔ Rust Parity)**:
   * **Nix**: add `nix/modules/r9/hardware.nix` and import it from `nix/modules/r9-node-options.nix`.
   * **Rust**: add `sys/src/lib/r9-nixcfg/src/schema/hardware.rs` and wire it into `sys/src/lib/r9-nixcfg/src/schema/mod.rs`.
   * **Option Tree**:
     * `hardware.platform` (`enum`: `"virt"`, `"q35"`, `"raspi3b"`, `"raspi4b"`, `"orangepi5pro"`, `"orangepi_rv2"` — dynamic default by `system.arch`: `"q35"` on `x86_64`, `"virt"` on `aarch64`/`riscv64`).
     * `hardware.dtb` (`nullOr str`, default `null`).
     * `hardware.drivers.<subsystem>.<driver>.enable` (`bool`, default `false` — or platform-appropriate defaults when a `nix/hardware/*.nix` module is imported):
       * `virt.virtio`
       * `bus.{dwcPcie, bcm2711Pcie, bcm2711Bus, xhci, usbHid, dwc2}`
       * `storage.{nvme, sdhci, dwMshc}`
       * `network.{dwmac4, yt6801, phyYt8531, k1Emac, bcmGenet, phyBcm54213, ap6256BtWpa, brcmfmac}`
       * `serial.{uart16550}`
       * `irq.{gicv3Its, plic}`
       * `soc.{rk3588, rk3588Aux, rk3588ThermalFan, k1, k1Aux, bcm2711Aux}`
       * `display.{simplefb, vc4, v3d}`
       * `media.{bcm2711Hevc, bcm2711Unicam}`
       * `audio.{es8388, bcm2711Audio}`
     * `hardware.extraKernelFeatures` (`listOf str`, default `[]` — escape hatch for experimental drivers).
     * **Computed Projection in `normalizedSpec.hardware`**:
       * `platform`, `dtb`, `drivers`, and **`kernelFeatures`** (sorted, deduplicated list of `drv-*` feature names derived deterministically from enabled `hardware.drivers.*` + their transitive dependencies + `extraKernelFeatures`).
   * **Validation Codes (`[E_HW_*]`, identical in Nix & Rust)**:
     * `E_HW_PLATFORM_ARCH`: `hardware.platform` incompatible with `system.arch` (e.g., `q35` on `aarch64`, `orangepi_rv2` on `x86_64`).
     * `E_HW_DRIVER_ARCH`: arch-specific SoC driver enabled on wrong ISA (e.g., `soc.bcm2711Aux` or `soc.rk3588` on `x86_64`/`riscv64`; `soc.k1` or `irq.plic` on non-`riscv64`).
     * `E_HW_DRIVER_DEP`: missing prerequisite when strict dependency check fails (e.g., `bus.usbHid` without `bus.xhci`, `network.yt6801` without `bus.dwcPcie`, `network.brcmfmac` without `storage.sdhci` or `storage.dwMshc`).
     * `E_HW_UNKNOWN_FEATURE`: `hardware.extraKernelFeatures` entry not in the known `drv-*` registry.
2. **Composable Hardware Library (`nix/hardware/`)**:
   * `nix/hardware/soc/bcm2711.nix`, `nix/hardware/soc/rk3588.nix`, `nix/hardware/soc/spacemit-k1.nix`
   * `nix/hardware/boards/virt.nix`, `nix/hardware/boards/q35.nix`, `nix/hardware/boards/raspi4b.nix`, `nix/hardware/boards/orangepi5pro.nix`, `nix/hardware/boards/orangepi-rv2.nix`
   * Update `nix/profiles/raspi4b.nix` (and any `orangepi5pro.nix` / `orangepi-rv2.nix`) to import `../hardware/boards/<board>.nix` with `lib.mkDefault` so users can flip any individual driver (`hardware.drivers.bus.usbHid.enable = false;`).
3. **Generated Option Reference & Parity Fixtures**:
   * Regenerate `docs/r9-nix-options-reference.md` via `r9-nixcfg`'s generator so `option_reference_matches_generated_markdown` stays green.
   * Add positive fixtures (`gates/nixcfg/fixtures/valid-hardware-*.nix`) and negative fixtures (`invalid-hw-*.nix`) covering every `[E_HW_*]` code.
4. **Parameterized Kernel Builder in `flake.nix` & `nix/launch/`**:
   * Extract a reusable `mkKernel { arch, config, release ? false, kernelFeatures ? [], extraName ? "" }` helper in `flake.nix` that passes `--features <csv>` into `cargo xtask build`, so existing `kernel-virt` / `kernel-x64` attributes use it AND `r9KernelForNode nodeModule` builds a minimal, Nix-store-cached kernel keyed strictly on `(arch, config, release, kernelFeatures)`.

**Verification Gate for Step 3:**
* `nix develop -c cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml` — 100% pass.
* `nix develop -c cargo test --manifest-path tools/nixcfg-parity/Cargo.toml` — 100% pass (bit-exact Nix vs Rust JSON, option sets, reference markdown, `nix flake check --no-build`).
* `nix eval` on a custom user module importing `nix/hardware/boards/raspi4b.nix` with `hardware.drivers.bus.usbHid.enable = false;` produces `normalizedSpec.hardware.kernelFeatures` without `"drv-usb-hid"`.

---

### Step 4 — Extract `drivers/` Workspace Crate

**Objective:** Move all 34 portable hardware driver modules (plus their `*_tests.rs` and `driver_registry.rs`) out of `port/` into a dedicated `#![forbid(unsafe_code)]`, `#![no_std]` workspace crate `drivers/`, keeping `port/` strictly the Plan 9 OS core.

1. **Create `drivers/` crate** (added to root `Cargo.toml` `[workspace].members`):
   * `drivers/Cargo.toml`: `edition = "2024"`, `[lints] workspace = true`, `port = { path = "../port" }`, `default = []`, all `drv-*` and `board-*` features moved here.
   * Organize cleanly by subsystem:
     * `drivers/src/lib.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`, `extern crate alloc;`)
     * `drivers/src/registry.rs` (FDT + PCIe probe tables)
     * `drivers/src/bus/{mod.rs, dwc_pcie.rs, bcm2711_pcie.rs, bcm2711_bus.rs}`
     * `drivers/src/usb/{mod.rs, xhci.rs, usb_hid.rs, dwc2.rs}`
     * `drivers/src/storage/{mod.rs, nvme.rs, sdhci.rs, dw_mshc.rs}`
     * `drivers/src/net/{mod.rs, dwmac4.rs, yt6801.rs, phy_yt8531.rs, k1_emac.rs, bcm_genet.rs, phy_bcm54213.rs, ap6256_bt_wpa.rs, brcmfmac.rs}`
     * `drivers/src/serial/{mod.rs, uart16550.rs}`
     * `drivers/src/irq/{mod.rs, gicv3_its.rs, plic.rs}`
     * `drivers/src/soc/{mod.rs, rk3588_soc.rs, rk3588_aux.rs, rk3588_thermal_fan.rs, k1_soc.rs, k1_aux.rs, bcm2711_aux.rs}`
     * `drivers/src/display/{mod.rs, simplefb.rs, vc4_display.rs, v3d.rs, bcm2711_hevc.rs, bcm2711_unicam.rs}`
     * `drivers/src/audio/{mod.rs, es8388.rs, bcm2711_audio.rs}`
     * `drivers/src/virt/{mod.rs, virtio.rs}`
   * Keep flat top-level `pub use` re-exports in `drivers/src/lib.rs` (e.g., `pub use storage::nvme;`) so import migration from `port::<drv>` to `drivers::<drv>` is mechanical and concise.
2. **Update architecture crates (`aarch64`, `x86_64`, `riscv64`)**:
   * Add `drivers = { path = "../drivers", default-features = false }`.
   * Point `drv-*` / `board-*` features at `drivers/drv-*` instead of `port/drv-*`.
   * Switch driver imports in `aarch64/src/platform/`, `x86_64/src/platform/`, and `riscv64/src/platform/` from `port::<drv>` to `drivers::<drv>`.
3. **Update `xtask/src/lintcontract.rs` & `xtask` test/check legs**:
   * Add Rule **R8** to `lintcontract.rs`:
     * `drivers/src/lib.rs` carries `#![forbid(unsafe_code)]`, zero `unsafe` tokens anywhere under `drivers/src/`.
     * `drivers/Cargo.toml` inherits `[lints] workspace = true` and depends only on `port` (never directly on `crypto`/`ds` or arch crates).
     * `port/Cargo.toml` must NOT depend on `drivers` (enforces acyclic `arch -> drivers -> port`).
   * Include `cargo test -p drivers` and `cargo clippy -p drivers` in `cargo xtask check` / `cargo xtask test`.

**Verification Gate for Step 4:**
* `cargo test -p port && cargo test -p drivers` — 100% pass.
* `cargo test -p xtask lintcontract` — passes with new R8 unit tests.
* `cargo xtask check` and kernel builds for `aarch64` (`virtshell`, `virtdesktop`, `raspi4bshell`, `orangepi5pro*`), `x86_64` (`q35desktop`, `q35churnshell`), and `riscv64` (`virt`) all pass with zero warnings.
* Verify `nm` on `virtshell` / `q35desktop` confirms zero `bcm2711`/`rk3588`/`k1` symbols, and `nm` on `raspi4bshell` confirms zero `virtio`/`rk3588`/`k1` symbols.

---

## Parallel Execution Wave Map (For Orchestrators)

The 4 steps parallelize cleanly across disjoint file boundaries so subagents never collide:

* **Wave 0 (Setup)**: Create a dedicated worktree off `main` (rebased cleanly on any freshly merged bare-metal drivers) and verify baseline `cargo test -p port`.
* **Wave 1 (Step 1 — 3 parallel subagents + 1 integration commit)**:
  * **Agent 1A (`port/` decoupling + feature graph)**: `port/src/devsd.rs`, `port/src/virtio.rs`, `port/src/es8388.rs`, `port/Cargo.toml`, `port/src/lib.rs`.
  * **Agent 1B (`xtask` CLI + TOML feature plumbing)**: `xtask/src/config.rs`, `xtask/src/main.rs` (`--features`, `--no-default-features`, `--spec` ingestion + unit tests).
  * **Agent 1C (`{aarch64,x86_64,riscv64}/lib/config_*.toml` audit & prep)**: prepare feature tables for all 35 TOML configs (applied right after 1A lands, along with arch `Cargo.toml` feature forwarding and `#[cfg(feature = "...")]` guards in `platform/`).
* **Wave 2 (Step 2 + Step 3A in parallel — 4 parallel subagents, zero file overlap!)**:
  * **Agent 2A (FDT + PCIe Registry core)**: `port/src/driver_registry.rs` + `port/src/driver_registry_tests.rs`.
  * **Agent 3A (Nix `hardware.*` module + `nix/hardware/` library)**: `nix/modules/r9/hardware.nix`, `nix/modules/r9-node-options.nix`, `nix/hardware/{soc,boards}/*.nix`, `nix/profiles/*.nix`.
  * **Agent 3B (Rust `r9-nixcfg` mirror)**: `sys/src/lib/r9-nixcfg/src/schema/hardware.rs`, `sys/src/lib/r9-nixcfg/src/schema/mod.rs`, unit tests.
  * **Agent 3C (Fixtures + `flake.nix` `mkKernel` helper)**: `gates/nixcfg/fixtures/{valid-hardware-*,invalid-hw-*}.nix` + `flake.nix` parameterized `mkKernel`.
  * *(Sync barrier: wire `driver_registry` into `raspi4b`/`orangepi5pro`/`riscv64` `board.rs`, regenerate `docs/r9-nix-options-reference.md`, run full `r9-nixcfg` + `nixcfg-parity` + `xtask` test gates.)*
* **Wave 3 (Step 4 — Crate Extraction, 3 parallel subagents after skeleton commit)**:
  * Create `drivers/Cargo.toml`, root `Cargo.toml` member, move driver files + tests into `drivers/src/{bus,usb,storage,net,serial,irq,soc,display,audio,virt}/`.
  * **Agent 4A (`aarch64/` import + Cargo migration)**: `aarch64/Cargo.toml`, `aarch64/src/platform/**`.
  * **Agent 4B (`x86_64/` + `riscv64/` import + Cargo migration)**: `{x86_64,riscv64}/Cargo.toml`, `{x86_64,riscv64}/src/**`.
  * **Agent 4C (`xtask/src/lintcontract.rs` R8 + `xtask` workspace test/check integration)**: `xtask/src/lintcontract.rs`, `xtask/src/main.rs`.
  * *(Final gate: `cargo test -p port -p drivers -p xtask`, `r9-nixcfg`, `nixcfg-parity`, `cargo xtask check`, multi-board ELF symbol audit.)*
