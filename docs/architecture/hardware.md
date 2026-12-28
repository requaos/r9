# Hardware and composable drivers

> **Status:** Current implementation with host and cross-build evidence; physical board support remains platform-specific and incomplete.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The `drivers/` crate, feature/probe registries, Nix hardware modules, virtual platforms, Raspberry Pi, and Orange Pi boards. External Orange Pi physical bring-up is ongoing and is not merged into this baseline; this page makes no claim about new external results.

## Composable architecture

Portable hardware drivers live in the dedicated `drivers/` crate, not in the Plan 9 device core. The dependency direction is `arch -> drivers -> port`; `port` never depends on `drivers`. Both `drivers` and `crypto` forbid unsafe code crate-wide, while architecture-specific MMIO and privileged operations remain behind their own audited boundaries.

```mermaid
flowchart TD
    CFG[Config TOML / normalizedSpec.hardware] --> X[xtask feature selection]
    NIX[Nix board + SoC modules] --> CFG
    X --> ARCH[Architecture crate]
    ARCH --> DRIVERS[drivers crate: selected drv-* features]
    DRIVERS --> PORT[port: Plan 9 device interfaces]
    DRIVERS --> REG[FDT + PCIe probe tables]
    REG --> FDT[IRQ -> clock/reset -> bus -> device]
    REG --> PCI[PCI vendor/device/class matching]
    FDT --> HW[Published hardware]
    PCI --> HW
    HW --> NS[#S #l #A #G #i and other synthetic files]
```

Every driver feature defaults to off. Board bundles select only the intended platform drivers, and feature-dependent module exports disappear when a driver is disabled. Optional Orange Pi accelerators (`drv-mali`, `drv-vop2`, `drv-rockchip-hdmi`, `drv-rockchip-dp`, `drv-lt8711uxd`, and `drv-rknn`) are independent and are not enabled by the base Orange Pi bundle or `all-drivers`.

Sources: [`drivers/Cargo.toml`](../../drivers/Cargo.toml), [`drivers/src/lib.rs`](../../drivers/src/lib.rs), and [`nix/hardware`](../../nix/hardware).

## Probe registry

`drivers::registry` provides allocation-free descriptor tables:

- `FdtDriver` matches exact compatible strings and probes in priority order: **IRQ controller → clock/reset → bus controller → device**.
- `PciDriver` matches optional vendor, device, class, subclass, and programming-interface fields.
- `ProbeSummary` records matched, probed, skipped, failed, and excluded drivers plus the last failure. A probe failure is recorded and later drivers continue.
- `nodrv=name1,name2` excludes compiled-in drivers at boot for diagnosis without rebuilding.

```mermaid
flowchart TD
    A[Static FDT / PCI descriptor table] --> B{nodrv excludes driver?}
    B -- Yes --> X[Count excluded; do not probe]
    B -- No --> C{Compatible / ID matches?}
    C -- No --> Y[Count skipped]
    C -- Yes --> D[Invoke probe in deterministic order]
    D --> E{Result}
    E -- Ok --> F[Count probed]
    E -- Err --> G[Record failed + last error; continue]
    F --> H[Next driver / device]
    G --> H
    X --> H
    Y --> H
```

The accelerator registry additionally separates capabilities. Mali may carry render/compute/display capabilities; RKNN is compute-only and must not acquire graphics or display endpoints. This is a namespace and ownership boundary, not proof that either accelerator works on silicon.

## Declarative selection

Nix board modules import SoC defaults and allow individual overrides. `normalizedSpec.hardware.kernelFeatures` is the sorted, deduplicated projection consumed by `xtask` and the Nix kernel builder.

```nix
{
  imports = [ ./nix/hardware/boards/raspi4b.nix ];

  # Remove one driver without editing the board module or platform board.rs.
  hardware.drivers.bus.usbHid.enable = false;
}
```

`--features` overrides the config's feature list, so include the board bundle when adding an optional accelerator:

```sh
cargo xtask build --arch aarch64 --config orangepi5pro \
  --features board-orangepi5pro,drv-rknn

# Minimal headless Pi 4B example
cargo xtask build --arch aarch64 --config raspi4bshell \
  --features drv-bcm2711-aux,drv-sdhci
```

At boot, a command-line exclusion can disable a compiled-in driver without changing the image:

```text
nodrv=usb_hid,brcmfmac
```

## Driver families

| Family | Current portable cores |
|---|---|
| Virtual I/O | VirtIO block/net/console/GPU/input/sound and multiport support |
| Bus / USB | DWC PCIe, BCM2711 PCIe/bus, xHCI, USB HID, DWC2 |
| Storage | NVMe, SDHCI and SD card, DesignWare MSHC |
| Wired network | DWMAC4, YT6801, YT8531, K1 EMAC, BCM GENET, BCM54213 |
| Wireless | AP6256 WPA/BT support and Broadcom FullMAC |
| Serial / IRQ | 16550 variants, GICv3 ITS, PLIC |
| SoC support | RK3588, K1, BCM2711 auxiliary, clock/reset, thermal/fan |
| Display / GPU / media | SimpleFB, VC4, V3D, VOP2, Rockchip HDMI/DP, LT8711UXD, Mali, HEVC, Unicam |
| Compute-only NPU | Rocket/RKNN model, tensor, queue, fence, timeout and recovery core |
| Audio | ES8388 and BCM2711 audio |

Presence in this table means implementation and host tests exist. It does not mean every board probes or uses every core.

## Platform matrix

| Platform | Selected implementation and notable constraints | Evidence status and remaining work |
|---|---|---|
| **QEMU `virt` (aarch64)** | `board-virt`: VirtIO and optional NVMe; primary development, migration, mesh, and desktop venue | Multiple standalone QEMU gates exist, each with its own ledger. Not physical evidence. |
| **QEMU `q35` (x86_64)** | `board-q35`: VirtIO; GRUB/ISO boot channel | Symmetric build/harness support; several live gates require an `x86_64-linux` venue. |
| **QEMU `virt` (riscv64)** | `board-riscv-virt`: DWC PCIe, NVMe, PLIC | Architecture/bring-up venue; no Orange Pi hardware claim. |
| **Raspberry Pi 3B** | Console, mailbox, mini-UART/PL011 platform modules; empty board bundle | Source-level platform support only; no current full hardware acceptance claim. |
| **Raspberry Pi 4B** | BCM2711 aux/PCIe/bus/audio, GENET + BCM54213, SDHCI, AP6256/BCM43455, xHCI/HID, DWC2; optional VC4/V3D/media | Host mocks and cross-builds. Physical Pi 4B display/network validation is not claimed in the current full-scene ledger. |
| **Orange Pi 5 Pro** | RK3588S, 16 GB LPDDR5, eight Cortex-A55/A76 cores, GIC-600/ITS, DWC PCIe/NVMe, YT6801 PCIe GbE, SDHCI/DW-MSHC, AP6256, xHCI, ES8388; optional Mali/VOP2/HDMI/DP/RKNN | Host tests and feature-matrix builds. Existing ledgers leave physical display, GPU, NPU, and native-model acceptance pending. |
| **Orange Pi RV2** | SpacemiT K1, 8 GB LPDDR4X, eight X60 RV64 cores, Sv39, PLIC, K1 EMAC + YT8531, AP6256, xHCI, SimpleFB/ES8388; optional RVV-IME backend | Early platform glue and host tests. Base Nix profile keeps NVMe disabled pending validation. Physical bring-up is ongoing externally and not merged here. |
| **Nezha (riscv64)** | Platform module exists | No committed board bundle or current acceptance evidence; do not infer support from the directory name. |

## Raspberry Pi specifics

The Pi 4B's wired GENET interface remains `ether0`. BCM43455 SDIO Wi-Fi can publish as wireless `ether1` when the firmware, NVRAM, and CLM blob are present on boot media. Missing firmware is intended to degrade to Ethernet-only rather than panic. The Pi's composable defaults include USB and audio while leaving heavier media paths optional.

Current evidence is host mock, packet oracle, and cross-build evidence. In particular, the [full-scene verification ledger](../rio-gpui-full-scene/VERIFICATION.md) records no physical Raspberry Pi 4B scanout run. A successful Pi feature build is therefore not a display or network completion claim.

## Orange Pi 5 Pro specifics

The Orange Pi 5 Pro uses non-contiguous physical memory around the 32-bit MMIO hole and non-coherent peripheral DMA. Platform code must consume the runtime FDT's `/memory` and `/reserved-memory` rather than assuming one flat 16 GB bank. DMA descriptors and buffers require explicit cache maintenance or suitable non-cacheable mappings.

The intended boot chain is eMMC-hosted SPL/TF-A plus U-Boot or EDK2, then r9 from NVMe. The YT6801 is a PCIe NIC using a DWMAC4 core, not the SoC's built-in GMAC. AP6256 Wi-Fi shares portable code with the RV2 but has board-specific power and 32.768 kHz clock requirements.

The [GPU/NPU ledger](../orangepi5pro-gpu-npu/VERIFICATION.md) records host tests and feature/ELF checks while leaving all physical rows pending. The [native LLM ledger](../orangepi5pro-native-llm/VERIFICATION.md) similarly limits its passing N0 results to host/CPU oracles and synthetic artifacts. Mali production display remains fail-closed where the platform backend is unavailable.

## Orange Pi RV2 specifics

The RV2's K1 has split DRAM and device-specific DMA windows. The safe common rule is a **low-2 GiB DMA pool** for NVMe queues/PRPs/bounce buffers, EMAC descriptors/packets, SDIO/SDHCI buffers, and xHCI rings. Below `0x8000_0000`, DMA and CPU physical addresses are 1:1 on every relevant bus. The platform prints `low-2GiB DMA mandatory` during initialization.

Other load-bearing constraints are Sv39 rather than Sv48, non-coherent DMA with Zicbom/Svpbmt handling, OpenSBI boot, PLIC/CLINT or Sstc timing, and board-specific AP6256 power/LPO sequencing. RVV 1.0 and the SpacemiT IME instruction path have scalar host oracles; those oracles do not prove instruction execution on the board.

The base [`orangepi-rv2.nix`](../../nix/hardware/boards/orangepi-rv2.nix) enables SDHCI, networking, USB, SimpleFB, and ES8388 but keeps NVMe disabled for initial bring-up. External physical Orange Pi work is ongoing and not merged into this baseline; no new boot, storage, network, display, or inference result is asserted here.

## Evidence and validation

For this documentation pass, `cargo test -p drivers --lib` completed with **834 passed, 0 failed**. These tests cover registries, codecs, DMA/descriptor models, network drivers, storage, USB, display/GPU/NPU models, audio, and VirtIO backends. They are host mocks and packet/functional oracles, not physical evidence.

Useful validation commands for a changed platform are:

```sh
cargo test -p drivers --lib
cargo xtask check
cargo xtask build --arch aarch64 --config virtshell
cargo xtask build --arch aarch64 --config raspi4bshell
cargo xtask build --arch aarch64 --config orangepi5pro
cargo xtask build --arch x86-64 --config q35desktop
cargo xtask build --arch riscv64 --config orangepi_rv2
```

Also inspect the resulting ELF for unwanted SoC symbols, run feature-independent builds, and record physical evidence separately with board, firmware, DTB, kernel commit/features, device backend, and observed result. Standalone QEMU evidence is not minimega evidence, and neither is physical evidence.

## Related material

- [Networking and audio](networking.md) — synthetic network/audio interfaces and current protocol behavior.
- [Virtualization and inference](virtualization-and-inference.md) — accelerator backends and their evidence limits.
- [Security architecture](security.md) — unsafe-code and device-ownership boundaries.
- [Composable driver design](../composable-hardware-drivers-plan.md) — original rollout rationale; current source above defines what landed.
- [Bare-metal hardware reference](../bare-metal-targets-orangepi5-rv2.md) — board register maps, boot flows, and DMA constraints.
