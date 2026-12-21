# Bare-Metal Targets: Orange Pi 5 Pro (16 GB) & Orange Pi RV2 (8 GB)

**Hardware Reference & Driver Scoping Roadmap for Plan r9**

This document captures the verified hardware specifications, physical memory/DMA constraints, boot flows, and driver scoping for our initial bare-metal test fleet:

* **1× Orange Pi 5 Pro (16 GB)** — `aarch64` target (Rockchip RK3588S, LPDDR5), **128 GB eMMC module** (bootloader + recovery) + 1 TB NVMe on M.2 2280 M-key
* **2× Orange Pi RV2 (8 GB)** — `riscv64` targets (Ky X1 / SpacemiT K1, LPDDR4X), 1 TB NVMe on M.2 2280 M-key each

Hardware addresses, interrupt mappings, compatible strings, DMA windows, and silicon quirks below are verified against mainline Linux device trees (`rk3588s-orangepi-5-pro.dts`, `rk3588s-orangepi-5.dtsi`, `rk3588-base.dtsi`, `k1-orangepi-rv2.dts`, `k1.dtsi`) and mainline drivers (`pcie-dw-rockchip.c`, `pcie-spacemit-k1.c`, `k1_emac.h`, `gpio-spacemit-k1.c`, `phy-k1-pcie.c`, `i2c-k1.c`, `dwmac-motorcomm`), plus real-hardware AP6256 Wi-Fi bring-up findings, then mapped against the existing `r9` kernel tree (`port/`, `aarch64/`, `riscv64/`).

---

## 1. Orange Pi 5 Pro (16 GB) — `aarch64` Target

### 1.1 SoC, CPU, Memory & Interrupt Architecture

| Subsystem | Specification |
| :--- | :--- |
| **Board / Compatible** | Xunlong Orange Pi 5 Pro (`"xunlong,orangepi-5-pro"`, `"rockchip,rk3588s"`) |
| **SoC** | Rockchip RK3588S (8nm), ARMv8.2-A |
| **CPU Topology** | 8 cores in 3 DynamIQ clusters (big.LITTLE):<br>• **Cluster 0 (LITTLE)**: 4× Cortex-A55 @ up to 1.8 GHz (`MPIDR` `0x000`–`0x300`), 32 KiB L1I + 32 KiB L1D, 128 KiB private L2 per core<br>• **Cluster 1 (big)**: 2× Cortex-A76 @ up to 2.4 GHz (`MPIDR` `0x400`, `0x500`), 64 KiB L1I + 64 KiB L1D, 512 KiB private L2 per core<br>• **Cluster 2 (big)**: 2× Cortex-A76 @ up to 2.4 GHz (`MPIDR` `0x600`, `0x700`), 64 KiB L1I + 64 KiB L1D, 512 KiB private L2 per core<br>• **Shared L3**: 3 MiB unified (DSU), 64-byte cache lines |
| **Memory (16 GB)** | **16 GB LPDDR5**. **Non-contiguous physical address map** due to the 32-bit MMIO hole (`0xF000_0000`–`0xFFFF_FFFF`): low DRAM sits below `0xF000_0000`, remaining banks begin at `0x1_0000_0000`+. Always parse `/memory` and `/reserved-memory` (including TF-A/OP-TEE regions and SCMI shared memory at `0x0010_F000`, size `0x100`) from the FDT passed by firmware. |
| **Interrupt Controller** | ARM GIC-600 (**GICv3**):<br>• `GICD` (Distributor): `0xFE60_0000` (64 KiB)<br>• `GICR` (Redistributors): `0xFE68_0000` (1 MiB, 8 × 128 KiB frames)<br>• `ITS0` (PCIe MSI/MSI-X): `0xFE64_0000` (128 KiB; `pcie2x1l1` `msi-map` `0x3000`–`0x3FFF`, `pcie2x1l2` `msi-map` `0x4000`–`0x4FFF`)<br>• `ITS1`: `0xFE66_0000` (128 KiB)<br>• `MBI` alias: `0xFE61_0000` (SPIs 424–479) |
| **Timers** | ARMv8 Generic Timer driven by 24 MHz `xin24m` reference (GIC PPIs: sec-phys 13, non-sec phys 14, virt 11, hyp-phys 10, hyp-virt 12). Additional MMIO timer `timer0@0xFEAE_0000` (SPI 289). |
| **Firmware Services** | • **PSCI 1.0** (`"arm,psci-1.0"`, method `smc`) provided by TF-A BL31 for secondary CPU bring-up (`CPU_ON`), idle, reboot, and poweroff.<br>• **ARM SCMI** over SMC (`arm,smc-id = 0x8200_0010`, shmem `0x0010_F000`) controlling CPU/GPU/NPU/SD/TRNG clocks and resets. |
| **DMA & Cache Coherency** | **Non-coherent** across SoC peripherals **and GIC-600 ITS/LPI tables** (`dma-noncoherent` on `gic`, `its0`, `its1`). DMA buffers require explicit `DC CVAC` / `DC IVAC` / `DC CIVAC` maintenance (or Normal Non-Cacheable mappings for descriptor rings and ITS command/device/collection/LPI tables). |

### 1.2 Peripheral & Register Map (Orange Pi 5 Pro)

| Peripheral | Controller / Part | Base Address(es) | Interrupt(s) | Board Wiring & Driver Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Debug Serial** | `uart2` (`rockchip,rk3588-uart`, `snps,dw-apb-uart`) | `0xFEB5_0000` (256 B) | GIC SPI 333 | 3-pin 3.3V header (`uart2m0_xfer`). **1,500,000 baud 8N1** default. `reg-shift = 2`, `reg-io-width = 4`. Handle DW busy-detect (`IIR == 0x07`) on `LCR` writes. |
| **M.2 2280 NVMe (PCIe)** | `pcie2x1l1` (**Synopsys DWC PCIe 2.0 ×1**, `rockchip,rk3588-pcie`) + `combphy2_psu` (`rockchip,rk3588-naneng-combphy`) | `apb`: `0xFE18_0000` (64 KiB)<br>`dbi`: `0xA_40C0_0000` (4 MiB, 64-bit!)<br>`cfg`: `0xF300_0000` (1 MiB)<br>`phy`: `0xFEE2_0000` (256 B) | GIC SPI 248 (sys), 247 (pmc), 246 (msg), **245 (legacy INTx)**, 244 (err); MSI/MSI-X via `ITS0` (`0x3000`) | Bus range `0x30`–`0x3F`. Windows: I/O `0xF310_0000` (1 MiB), 32-bit MEM `0xF320_0000` (14 MiB), 64-bit Prefetch MEM `0x9_C000_0000` (1 GiB). Power rail: always-on `vcc_3v3_s3`; `PERST#` on **`GPIO4_A2`** (active high, `supports-clkreq`). Quirk: override `n_fts = 255` and clear bogus RC BAR0/BAR1 via DBI2. |
| **Gigabit Ethernet (PCIe NIC)** | **Motorcomm YT6801 (`PCI ID 1F0A:6801`)** on `pcie2x1l2` (**Synopsys DWC PCIe 2.0 ×1**) + `combphy0_ps` | `apb`: `0xFE19_0000` (64 KiB)<br>`dbi`: `0xA_4100_0000` (4 MiB, 64-bit!)<br>`cfg`: `0xF400_0000` (1 MiB)<br>`phy`: `0xFEE0_0000` (256 B) | GIC SPI 253 (sys), 252 (pmc), 251 (msg), **250 (legacy INTx)**, 249 (err); MSI/MSI-X via `ITS0` (`0x4000`) | **Not built-in `gmac1`!** Bus range `0x40`–`0x4F`; MEM `0xF420_0000` / `0xA_0000_0000`. Power rail `vcc3v3_eth` on **`GPIO3_B7`** (active high, 50 ms delay); `PERST#` on **`GPIO3_D1`** (active high). YT6801 uses a **Synopsys DWMAC4 core** behind PCIe (`CONFIG_DWMAC_MOTORCOMM` in mainline Linux `stmmac`), so `port/src/dwmac4.rs` is directly reusable behind a thin PCIe BAR wrapper! |
| **Wi-Fi 5 + BT 5.0** | **Ampak AP6256 (Broadcom BCM43456C5)** on `sdio` (`rockchip,rk3588-dw-mshc`) + `uart9` (BT) | `sdio`: `0xFE2D_0000` (16 KiB)<br>`uart9`: `0xFEBC_0000` (256 B) | GIC SPI 204 (`sdio`), 340 (`uart9`), `GPIO0_A0` (host-wake) | **Exact same AP6256 Wi-Fi chip as Orange Pi RV2!** 4-bit SDR104 SDIO. `WL_REG_ON` = **`GPIO0_D0`** (active-low via `sdio_pwrseq`, 200 ms post-power-on delay). **32.768 kHz LPO clock** comes from **`HYM8563` RTC `CLKOUT`** (`i2c6` `0x51`). BT on `uart9` (1.5 Mbps, RTS/CTS; shutdown `GPIO0_D5`, wake `GPIO0_C6`/`C5`). |
| **Boot Storage (128 GB eMMC + MicroSD)** | `sdhci` (`rockchip,rk3588-dwcmshc`, **128 GB eMMC module**), `sdmmc` (`dw-mshc`, TF card), `sfc` (unpopulated) | `sdhci`: `0xFE2E_0000` (64 KiB)<br>`sdmmc`: `0xFE2C_0000`<br>`sfc`: `0xFE2B_0000` | GIC SPI 205 (`sdhci`), 203 (`sdmmc`), 206 (`sfc`) | **128 GB eMMC module** (`sdhci`, 8-bit HS400-ES, standard SDHCI / Synopsys DWC MSHC) holds U-Boot/EDK2 UEFI (plus optional recovery `r9` image) since SPI NOR is unpopulated. Leaves the microSD slot free for rescue/flashing. |
| **USB 3.1 Gen1 & USB 2.0** | `usb_host0_xhci` (**Synopsys DWC3 / xHCI**) + EHCI/OHCI + USB 2.0 hub | `xhci0`: `0xFC00_0000`<br>`ehci/ohci`: `0xFC80_0000`–`0xFC8C_0000` | GIC SPI 220 (`xhci0`), 215/216/218/219 | Type-A USB3 host (`dr_mode = "host"`, VBUS `GPIO0_C4`) uses `usbdp_phy0` lanes 2/3 (lanes 0/1 feed the `LT8711UXD` DP-to-HDMI2.0 bridge). |
| **Clocks / Resets / PMU / GRF / Pinmux** | `cru`, `pmu`, `sys_grf`, `php_grf`, `ioc`, `gpio0`–`4` | `CRU`: `0xFD7C_0000`<br>`PMU`: `0xFD8D_8000`<br>`SYS_GRF`: `0xFD58_C000`<br>`PHP_GRF`: `0xFD5B_0000`<br>`IOC`: `0xFD5F_0000`<br>`GPIO0`: `0xFD8A_0000`<br>`GPIO1..4`: `0xFEC2..5_0000` | GIC SPI 277–281 (GPIO0–4) | Power domains in `PMU`: `PD_PCIE`, `PD_USB`, `PD_SDMMC`, `PD_SDIO`, `PD_GPU`, `PD_NPU`. |
| **PMIC & Regulators** | `RK806-1` (SPI), `RK8602`/`RK8603` (I2C) | `spi2@FEB2_0000` (CS0)<br>`i2c0@FD88_0000` (`0x42`, `0x43`)<br>`i2c2@FEAA_0000` (`0x42`) | GIC SPI 328 (`spi2`), 317 (`i2c0`), 319 (`i2c2`) | Configured by SPL/TF-A at boot; OS uses PSCI for power/reset unless doing DVFS. |
| **RTC (Wall Clock + Wi-Fi 32 kHz LPO)** | `HYM8563` (`haoyu,hym8563`) | `i2c6@FEC8_0000` (`0x51`) | GIC SPI 323 (`i2c6`), IRQ `GPIO0_B0` | Battery-backed wall clock **and** 32.768 kHz LPO clock source (`CLKOUT`) for AP6256 Wi-Fi/BT. |
| **TRNG / Watchdog / Thermal / Fan** | `rk3588-rng`, `snps,dw-wdt`, `rk3588-tsadc`, `pwm2` fan | `RNG`: `0xFE37_8000`<br>`WDT`: `0xFEAF_0000`<br>`TSADC`: `0xFEC0_0000`<br>`PWM2`: `0xFD8B_0020` | GIC SPI 400, 315, 397 | Hardware TRNG for entropy; 7 thermal sensors; 5V 2-pin PWM fan (`pwm2`). |
| **Display / GPU / NPU / Audio (Tier 3)** | VOP2 (`0xFDD9_0000`), HDMI 2.1 (`0xFDE8_0000`) + DP-HDMI 2.0, Mali-G610 MP4 (`0xFB00_0000`), 3-core 6 TOPS RKNN NPU (`0xFDAB_0000`–`0xFDAD_0000`), **Everest ES8388** (`i2c3` `0x11`, `i2s2_2ch@FE49_0000`) | — | — | Out of scope for initial headless bring-up. |

### 1.3 Boot Flow & Physical Bring-Up Notes (Orange Pi 5 Pro)

1. **NVMe Boot Path (via 128 GB eMMC)**: RK3588S BootROM **cannot** boot directly from PCIe/NVMe, and the Orange Pi 5 Pro ships with its SPI NOR flash pads unpopulated. With the **128 GB eMMC module** installed, the boot chain is clean and self-contained:
   `BootROM` → **128 GB eMMC (`sdhci@0xFE2E_0000`)** holding `SPL + TF-A (BL31)` + **Mainline U-Boot** (or **EDK2 UEFI** `edk2-rk3588`) + optional recovery `r9` kernel → PCIe/NVMe init (`pcie2x1l1`) → loads primary `r9` ELF/Image + FDT from the 1 TB NVMe. *(MicroSD stays free for MaskROM/rescue flashing.)*
2. **M.2 Physical Form Factor**: Full-length **M.2 2280** M-key slot (PCIe 2.0 ×1, ~400–450 MB/s). Standard 2280 1 TB NVMe drives fit directly with no overhang.
3. **Serial Adapter**: Default UART speed is **1,500,000 bps** (3.3V TTL). Use a USB-UART bridge verified for 1.5 Mbps (CP2102N, FT232H, or CH343; cheap CH340G/PL2303 dongles commonly drop bytes at 1.5 Mbps).
4. **Power**: 5V / 5A USB-C DC input (same power spec as the Orange Pi RV2).

---

## 2. Orange Pi RV2 (8 GB × 2) — `riscv64` Target

### 2.1 SoC, CPU, ISA, Memory & DMA Architecture

| Subsystem | Specification |
| :--- | :--- |
| **Board / Compatible** | Xunlong Orange Pi RV2 (`"xunlong,orangepi-rv2"`, `"spacemit,k1"`) |
| **SoC** | Ky X1 (= **SpacemiT K1**, 22nm) |
| **CPU Topology** | 8× SpacemiT X60 in-order dual-issue RV64 cores @ up to 1.6 GHz in 2 clusters of 4 (harts 0–3 in Cluster 0, harts 4–7 in Cluster 1). Per-core: 32 KiB L1I + 32 KiB L1D (64-byte lines). Per-cluster: 512 KiB unified L2. |
| **ISA Extensions** | **RVA22U64 + RVV 1.0 (256-bit VLEN)**:<br>`rv64imafdcbv_zic64b_zicbom_zicbop_zicboz_zicntr_zicond_zicsr_zifencei_zihintpause_zihpm_zfh_zba_zbb_zbc_zbs_zkt_zvfh_zvkt_sscofpmf_sstc_svinval_svnapot_svpbmt`<br>• **2 TOPS AI compute ("NPU")**: Not a separate MMIO peripheral — implemented in-CPU via SpacemiT **IME (`xsmtvdot` / `smt.vmadot`)** widening INT8/INT4 matrix instructions reusing the RVV 1.0 vector register file. Requires enabling `sstatus.VS` and lazy RVV context save/restore in `r9/riscv64`. |
| **MMU** | **`riscv,sv39`** (39-bit virtual address space, 3-level page tables — **NOT Sv48**) with **`Svpbmt`** (page-based memory types: PMA / NC / IO), `Svinval`, and `Svnapot`. |
| **Memory (8 GB)** | 8 GB LPDDR4X **split across a 2 GiB MMIO hole**:<br>• **Bank 0**: `0x0000_0000`–`0x7FFF_FFFF` (2 GiB)<br>• **MMIO / PCIe / QSPI hole**: `0x8000_0000`–`0xFFFF_FFFF` (2 GiB)<br>• **Bank 1**: `0x1_0000_0000`–`0x2_7FFF_FFFF` (6 GiB)<br>(Verify exact reserved ranges for OpenSBI at the base of Bank 0 from the runtime FDT.) |
| **Interrupts & Timers** | • **PLIC**: `0xE000_0000` (64 MiB, `"spacemit,k1-plic"`, `"sifive,plic-1.0.0"`, `riscv,ndev = 159`, 16 contexts = M+S per hart)<br>• **CLINT**: `0xE400_0000` (64 KiB, `"sifive,clint0"`, 24 MHz timebase)<br>• **`Sstc`** (`stimecmp` CSR): native S-mode timer interrupts at 24 MHz without SBI trap overhead<br>• **OpenSBI** (M-mode): HSM (`hart_start`), IPI (`sPI`), RFENCE, SRST (shutdown/reboot) |
| **DMA Coherency** | **SoC-wide `dma-noncoherent`** (`/soc` has `dma-noncoherent;`). All DMA rings and I/O buffers require explicit **`Zicbom`** cache maintenance (`cbo.clean`, `cbo.flush`, `cbo.inval` on 64-byte blocks) or **`Svpbmt` Non-Cacheable** page mappings. |

#### Critical Hardware Constraint: SpacemiT K1 `dma-ranges`

Per `k1.dtsi`, DMA address visibility varies by bus and is **neither 1:1 nor contiguous above 2 GiB**:

| Bus | Devices | Device DMA Range | Maps to CPU Physical RAM | Practical Impact |
| :--- | :--- | :--- | :--- | :--- |
| **`storage-bus`** | `usb_dwc3`, `sdhci0`, `sdhci1`, `emmc` | `0x0000_0000`–`0x7FFF_FFFF` | `0x0000_0000`–`0x7FFF_FFFF` (2 GiB) | **Low 2 GiB only.** RAM at `0x1_0000_0000+` is unreachable without bounce buffers. |
| **`network-bus`** | `eth0`, `eth1` | `0x0000_0000`–`0x7FFF_FFFF`<br>`0x8000_0000`–`0xFFFF_FFFF` | `0x0000_0000`–`0x7FFF_FFFF` (2 GiB)<br>`0x1_0000_0000`–`0x1_7FFF_FFFF` (2 GiB) | 32-bit DMA descriptors; CPU RAM above `0x1_8000_0000` (top 4 GiB) is unreachable. |
| **`pcie-bus`** | `pcie0`, `pcie1`, `pcie2` (NVMe) | `0x0000_0000`–`0x7FFF_FFFF`<br>`0xB800_0000`–`0x3_FFFF_FFFF` | `0x0000_0000`–`0x7FFF_FFFF` (2 GiB)<br>`0x1_3800_0000`–`0x4_7FFF_FFFF` | **Watch out:** addresses `>= 0x1_3800_0000` require a `-0x8000_0000` DMA offset, **AND CPU RAM `0x1_0000_0000`–`0x1_37FF_FFFF` (896 MiB) is a PCIe DMA blind spot!** |

**Design rule for `r9` on K1**: Reserve a dedicated **Low-2 GiB DMA page pool** (`phys < 0x8000_0000`) for all NVMe queues/PRPs/I/O bounce buffers, EMAC descriptor rings/packet buffers, SDIO/SDHCI buffers, and xHCI rings. Below `0x8000_0000`, DMA address == CPU physical address 1:1 on **every** bus.

### 2.2 Peripheral & Register Map (Orange Pi RV2)

| Peripheral | Controller / Part | Base Address(es) | Interrupt (PLIC) | Board Wiring & Driver Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Debug Serial** | `uart0` (`spacemit,k1-uart`, `intel,xscale-uart`) | `0xD401_7000` (256 B) | PLIC IRQ 42 | 3-pin 3.3V header (`uart0_2_cfg`), **115,200 baud 8N1**. `reg-shift = 2`, `reg-io-width = 4`. **Quirk**: must keep `IER_UUE` (bit 6, `0x40`) set or the UART unit shuts down. |
| **M.2 NVMe Slot 1** | `pcie1` (**Synopsys DWC PCIe 2.0 ×2**, `spacemit,k1-pcie`) + `pcie1_phy` | `dbi`: `0xCA40_0000` (4 KiB)<br>`atu`: `0xCA70_0000` (128 KiB)<br>`cfg`: `0x9F00_0000` (8 KiB)<br>`link`: `0xC0C2_0000` (4 KiB)<br>`phy`: `0xC0C1_0000` (4 KiB) | PLIC IRQ 142 (DWC built-in MSI) | Windows: I/O `0x9F00_2000` (1 MiB), 32-bit MEM `0x9000_0000` (240 MiB). APMU ctrl offset `0x3D4`. Shared 3.3V rail `EXT_PWR_EN` on `GPIO 116` (Bank 3, active high). Requires `rterm` calibrated by `combo_phy@C0B1_0000` (`PCIE_RCAL_RESULT 0x84`). **Erratum**: disable ASPM L1 in `PCI_EXP_LNKCAP` for NVMe stability. |
| **M.2 NVMe Slot 2** | `pcie2` (**Synopsys DWC PCIe 2.0 ×2**, `spacemit,k1-pcie`) + `pcie2_phy` | `dbi`: `0xCA80_0000` (4 KiB)<br>`atu`: `0xCAB0_0000` (128 KiB)<br>`cfg`: `0xB700_0000` (8 KiB)<br>`link`: `0xC0D2_0000` (4 KiB)<br>`phy`: `0xC0D1_0000` (4 KiB) | PLIC IRQ 143 (DWC built-in MSI) | Windows: I/O `0xB700_2000` (1 MiB), Prefetch MEM `0xA000_0000` (256 MiB), MEM `0xB000_0000` (112 MiB). APMU ctrl offset `0x3DC`. Shared `GPIO 116` power rail, `combo_phy` `rterm`, and ASPM L1 erratum. |
| **Dual Gigabit Ethernet** | `eth0` & `eth1` (**SpacemiT K1 EMAC**, `spacemit,k1-emac`) + 2× **Motorcomm YT8531C-CA** PHY | `eth0`: `0xCAC8_0000` (1 KiB)<br>`eth1`: `0xCAC8_1000` (1 KiB) | PLIC IRQ 131 (`eth0`), 133 (`eth1`) | Clean custom/Marvell-style EMAC with 16-byte TX/RX descriptors (`u32 desc0, desc1, buf1, buf2`). APMU offsets `0x3E4` (`eth0`) & `0x3EC` (`eth1`). RGMII-ID (`eth1` `tx-internal-delay-ps = 250`), PHYs @ MDIO addr `0x1`, resets `GPIO 110` (`eth0`) & `GPIO 115` (`eth1`, Bank 3), `auto-sleep-disabled`. |
| **MAC Address EEPROM** | `atmel,24c02` (256 B) | `i2c2@D401_2000` (`0x50`) | PLIC IRQ 38 (`i2c2`) | Stores factory Ethernet MAC addresses (`eth0`, `eth1`) in ONIE TLV format (CRC-32 verified). |
| **Wi-Fi 5 + BT 5.0** | **Ampak AP6256 (Broadcom BCM43456C5)** on `sdhci1` (`SDH1`) | `sdhci1`: `0xD428_0800` | PLIC IRQ 100 | **Exact same AP6256 Wi-Fi chip as Orange Pi 5 Pro!** 4-bit SDIO 3.0 @ 1.8 V, pins `GPIO 15..20` (MODE1, **pull-ups on all pads including CLK**). **Three traps**: (1) `EXT_PWR_EN = GPIO 116` enables VBAT, `WL_REG_ON = GPIO 67` enables radio; (2) must enable `32KOUT` LPO in SpacemiT P1 PMIC `RTC_CTRL` (`0x1D`) via `i2c8`; (3) `SDHCI_HOST_CONTROL2` at `0x3E` **must use 16-bit MMIO** (32-bit faults on RISC-V). |
| **SPI NOR Flash (16 MB)** | `qspi` (`spacemit,k1-qspi`, 128 Mb) | `0xD420_C000` (regs)<br>`0xB800_0000` (XIP, 12 MiB) | PLIC IRQ 117 | Fixed partitions: `bootinfo@0` (64 KiB), `private@0x10000`, `fsbl@0x20000` (256 KiB), `env@0x60000`, `opensbi@0x70000` (192 KiB), `uboot@0xA0000` (7.5 MiB). |
| **MicroSD & Optional eMMC** | `sdhci0` (TF card) & `emmc` (optional module) — `spacemit,k1-sdhci` | `sdhci0`: `0xD428_0000`<br>`emmc`: `0xD428_1000` | PLIC IRQ 99, 101 | `sdhci0`: 4-bit SDR104, card-detect `GPIO 80` (active low). `emmc`: 8-bit HS400-ES. |
| **USB 3.0 (×3) + USB 2.0** | `usb_dwc3` (**Synopsys DWC3 / xHCI**) + Genesys GL3510 hub (`05e3:0620`/`0610`) | `0xC0A0_0000` (64 KiB)<br>`combo_phy`: `0xC0B1_0000`<br>`usbphy2`: `0xC0A3_0000` | PLIC IRQ 125 | VBUS enable `GPIO 123` (Bank 3, active high). |
| **Clocks / Resets / Pinmux / GPIO** | `syscon_apbc`, `syscon_mpmu`, `pll`, `syscon_apmu`, `pinctrl`, `gpio` | `APBC`: `0xD401_5000`<br>`MPMU`: `0xD405_0000`<br>`PLL`: `0xD409_0000`<br>`APMU`: `0xD428_2800`<br>`PINCTRL`: `0xD401_E000`<br>`GPIO`: `0xD401_9000` | PLIC IRQ 58 (GPIO) | 4 GPIO banks × 32 pins = 128 GPIOs with **non-uniform bank offsets `{ 0x0, 0x4, 0x8, 0x100 }`** (Bank 3 at `+0x100` covers GPIOs 96–127). |
| **PMIC & Thermal** | **SpacemiT P1 (SPM8821)** on `i2c8`, `k1-tsensor` | `i2c8@D401_D800` (`0x41`)<br>`thermal@D401_8000` | PLIC IRQ 19 (`i2c8`), 64 (PMIC), 61 (thermal) | PMIC reg `0x1D` (`RTC_CTRL`) also supplies the board's only 32.768 kHz LPO (`32KOUT`) for AP6256 Wi-Fi. 5 thermal zones. |
| **Audio / Display / GPU (Tier 3)** | **Everest ES8388** audio, HDMI 2.0, PowerVR Rogue BXE-2-32 GPU (~16 GFLOPS, closed firmware/unsupported Mesa Vulkan) | — | — | Treat RV2 as headless NVMe + `RvvImeBackend` compute node (or SimpleFB `#i` 2D console if HDMI attached). |

### 2.3 Boot Flow & Physical Bring-Up Notes (Orange Pi RV2)

1. **NVMe Boot Path**: K1 BootROM loads first-stage firmware from the **16 MB SPI NOR flash** (or microSD/eMMC):
   `BootROM` → `FSBL` → `OpenSBI` (M-mode) → **U-Boot** (S-mode) → PCIe/NVMe init → loads `r9` ELF/Image + FDT from NVMe.
2. **Dual M.2 Form Factors**: One M.2 M-key slot accepts full-length **2280** drives, the other accepts **2230** drives. Both are PCIe 2.0 ×2 (~800 MB/s each).
3. **Serial Adapter**: Standard **115,200 bps** 3.3V TTL (works with any standard USB-UART adapter).
4. **Power**: 5V / 5A USB-C DC input (use a proper 5V/5A supply when running NVMe + dual GbE).

---

## 3. Cross-Board IP Overlap & Shared Driver Architecture

All three boards share nearly every major I/O and networking IP block, letting us keep architecture-neutral `#[forbid(unsafe_code)]` driver cores in `port/src/` and reuse them across `aarch64`, `riscv64`, and `x86_64`:

| Shared Driver (`port/src/`) | Status | OPi 5 Pro (`aarch64`) | OPi RV2 (`riscv64`) | Notes |
| :--- | :---: | :---: | :---: | :--- |
| **`nvme.rs`** (NVMe 1.4+ → `#S` `devsd`) | **Done (Batch A)** | Yes (`pcie2x1l1`) | Yes (`pcie1`, `pcie2`) | Admin/IO queues, PRP lists, Read/Write/Flush/DSM-TRIM, non-coherent DMA sync hooks. |
| **`dwc_pcie.rs`** (Synopsys DWC PCIe RC) | **Done (Batch A)** | Yes (`pcie2x1l1` NVMe **+** `pcie2x1l2` YT6801 NIC) | Yes (`pcie1`, `pcie2` NVMe) | Shared DBI, unrolled iATU, BAR allocator, K1 iMSI + ASPM-L1 quirk, RK3588 `n_fts` quirk. |
| **`phy_yt8531.rs`** (MDIO + Motorcomm YT8531C) | **Done (Batch A)** | Optional (YT6801 integrates Motorcomm PHY) | Yes (`eth0`, `eth1`) | Clause-22 MDIO + YT8531 extended regs (`0x1E`/`0x1F`) for RGMII delay & auto-sleep disable. |
| **`uart16550.rs`** (Parameterized MMIO 16550) | **Done (Batch A)** | Yes (`uart2` DW APB, 1.5 Mbps) | Yes (`uart0` XScale, 115.2k, `IER_UUE`) | 32-bit `reg-shift = 2` MMIO, DW busy-detect + XScale `IER_UUE` quirks. |
| **`dwmac4.rs`** (Synopsys DWMAC 4.20a) | **Batch B** | Yes (**Motorcomm YT6801 PCIe NIC** behind thin PCIe BAR glue) | — | Mainline Linux `dwmac-motorcomm` confirms YT6801 is a DWMAC4 core behind PCIe. |
| **`sdhci.rs`** (Standard SDHCI + SDIO 3.0) *(Tier 2)* | Planned | Yes (**128 GB eMMC** on `sdhci@FE2E_0000`, `dwcmshc`) | Yes (`sdhci0` TF, `sdhci1` AP6256 Wi-Fi SDIO, `emmc`) | Standard SDHCI core shared across OPi 5 Pro's 128 GB eMMC and all 3 K1 SDHCI controllers (with 16-bit `0x3E` access for RISC-V). |
| **`brcmfmac.rs`** (Broadcom FullMAC SDIO Wi-Fi 5) + Rust `aux/wpa` *(Tier 2)* | Planned | Yes (**AP6256** on `sdio@FE2D_0000` + `HYM8563` 32k LPO) | Yes (**AP6256** on `sdhci1@D428_0800` + `SPM8821` 32k LPO) | **Exact same BCM43456C5 Wi-Fi module on all 3 boards!** Modeled on 9front `ether4330.c` → `port::devether`. |
| **Synopsys DWC3 / xHCI USB 3.0** *(Tier 2)* | Planned | Yes (`xhci0`) | Yes (`usb_dwc3` + GL3510 hub) | Identical xHCI core on both boards. |
| **Everest ES8388 Audio Codec** *(Tier 3)* | Planned | Yes (`i2c3` `0x11`, `i2s2`) | Yes | Identical audio codec on both boards. |

---

## 4. Phased Driver Scoping & Bring-Up Roadmap

### Pre-Hardware `port/src/` Driver Batches (All `no_std`, `#[forbid(unsafe_code)]`, Host-Tested)
* **Batch A (Committed on `main`, `9a74a890`)**: `nvme`, `dwc_pcie`, `phy_yt8531`, `uart16550`.
* **Batch B (Orange Pi 5 Pro / RK3588S)**: `dwmac4` (reused behind YT6801 PCIe BAR glue), `rk3588_soc` (GPIO v2, PCIe Client APB, Naneng CombPHY, GRF), `rk3588_aux` (RK3588 TRNG, DW Watchdog, RK3588 I2C, HYM8563 RTC + 32 kHz CLKOUT), `gicv3_its` (non-coherent GIC-600 ITS for PCIe MSI-X).
  * *Small OPi 5 Pro addition when wiring platform glue*: a tiny **YT6801 PCIe BAR adapter** (`PCI ID 1F0A:6801`, ~80 LOC) wrapping `dwmac4` on `pcie2x1l2` instead of built-in `gmac1`.
* **Batch C (Orange Pi RV2 / SpacemiT K1)**: `k1_emac` (dual GbE MAC), `k1_soc` (K1 GPIO w/ `{0x0, 0x4, 0x8, 0x100}` bank offsets, K1 PCIe APMU/Link, Combo PHY `rterm` calibration + 2-lane PCIe PHY, K1 `dma-ranges` translator), `plic` (RISC-V PLIC for QEMU `virt` + K1), `k1_aux` (K1 I2C PIO, AT24C02 ONIE TLV MAC EEPROM parser, SpacemiT P1 PMIC helper).

### Phase 1 — Orange Pi 5 Pro (`aarch64`) Bare-Metal Bring-Up
*Fastest path to real hardware; `aarch64/` already has SMP (`smp.rs` PSCI `hvc`/`smc`, `MAX_CPUS = 64`), VMM, syscalls, GICv3 (`gicv3.rs`), ARM Generic Timer, and `DC CIVAC` cache maintenance (`cache.rs`).*

1. **Platform & Boot (`aarch64/src/platform/orangepi5pro/`)**:
   * Multi-bank FDT `/memory` & `/reserved-memory` ingestion for 16 GB LPDDR5.
   * Wire existing PSCI `smc` SMP (8 cores), GICv3 (`0xFE60_0000` / `0xFE68_0000`), and 24 MHz ARM Generic Timer.
   * Boot via U-Boot or `edk2-rk3588` installed on the **128 GB eMMC (`sdhci@0xFE2E_0000`)** → loads `r9` from the 1 TB NVMe.
2. **Console**: `port::uart16550` (`DesignWareApb`) on `uart2@0xFEB5_0000` (1.5 Mbps, GIC SPI 333).
3. **Storage (NVMe)**: `port::dwc_pcie` + `port::rk3588_soc` on **`pcie2x1l1@0xFE18_0000`** (`combphy2_psu@0xFEE2_0000`, `GPIO4_A2` `PERST#`) + `port::nvme` wired into `port::devsd` (`#S`), starting with polling / legacy INTx (SPI 245) then upgrading to `port::gicv3_its` MSI-X.
4. **Networking (Wired GbE)**: `port::dwc_pcie` + `port::rk3588_soc` on **`pcie2x1l2@0xFE19_0000`** (`combphy0_ps@0xFEE0_0000`, `GPIO3_B7` power, `GPIO3_D1` `PERST#`) + thin **YT6801 PCIe wrapper** over `port::dwmac4` wired into `port::devether`.

### Phase 2 — `riscv64` Architecture Parity (on QEMU `virt`)
*Bring `r9/riscv64` from early scaffolding to parity with `aarch64`/`x86_64` before touching RV2 silicon.*

1. **`Sv39` VMM** with **`Svpbmt`** (NC/IO attributes) and **`Zicbom`** cache-block maintenance helpers.
2. **Trap, Syscall, Context Switch, FPU + lazy RVV (`sstatus.VS`)** (`trap.rs`, `syscall.rs`, `swtch.rs`, `proc.rs`, `fpu.rs` — lazy RVV save/restore unlocks both RVV 1.0 and SpacemiT's 2 TOPS IME "NPU" for `r9-infer`).
3. **Interrupts, Timer & SMP**: Wire `port::plic`, **`Sstc`** (`stimecmp` CSR) 24 MHz timer with SBI fallback, and **OpenSBI HSM** SMP bring-up.
4. **Low-2 GiB DMA pool allocator** (mandatory for K1's `dma-ranges`).
5. Validate `port::nvme` end-to-end on QEMU `riscv64` `virt` (`-device nvme`).

### Phase 3 — Orange Pi RV2 (`riscv64`) Bare-Metal Bring-Up
1. **Platform & Console (`riscv64/src/platform/orangepi_rv2/`)**:
   * Split 8 GB RAM map (`0x0..0x8000_0000` + `0x1_0000_0000..0x2_8000_0000`), Low-2 GiB DMA pool, 8-hart OpenSBI HSM SMP, `port::plic` (`0xE000_0000`, 159 IRQs), `Sstc` 24 MHz timer.
   * `port::uart16550` (`XScalePxa`) on `uart0@0xD401_7000` (115,200 baud, PLIC IRQ 42, `IER_UUE` set).
2. **Storage (NVMe)**: `port::k1_soc` (`GPIO 116` power, `combo_phy` `rterm` calibration, 2-lane `pcie1_phy`/`pcie2_phy`, APMU/Link glue) + `port::dwc_pcie` (ASPM-L1 disabled, DWC built-in MSI on PLIC IRQ 142/143) + `port::nvme`.
3. **Dual Gigabit Networking**: `port::k1_emac` (`eth0@0xCAC8_0000`, `eth1@0xCAC8_1000`, PLIC IRQ 131/133) + `port::phy_yt8531` + `port::k1_aux` (`i2c2` `24c02` ONIE TLV factory MAC read so both RV2 nodes have distinct LAN MACs).

### Phase 4 — Tier 2 & Tier 3 Polish (Both Boards)

| Priority | Orange Pi 5 Pro (`aarch64`) | Orange Pi RV2 (`riscv64`) |
| :--- | :--- | :--- |
| **Tier 2 (Wi-Fi, Storage Recovery & QoL)** | • **Shared AP6256 Wi-Fi 5** (`dw-mshc` SDIO on `0xFE2D_0000` + `HYM8563` 32k LPO + shared `brcmfmac` + Rust `aux/wpa`)<br>• `gicv3_its` MSI-X for NVMe & YT6801<br>• `dw-mshc` microSD (`0xFE2C_0000`) & `dwcmshc` eMMC (`0xFE2E_0000`)<br>• `pwm2` fan control + `tsadc` thermal<br>• Shared DWC3 / xHCI USB 3.0 | • **Shared AP6256 Wi-Fi 5** (`sdhci` SDIO on `0xD428_0800` w/ 16-bit `0x3E` access + `SPM8821` reg `0x1D` 32k LPO + shared `brcmfmac` + Rust `aux/wpa`)<br>• `k1-sdhci` microSD / eMMC recovery<br>• `k1-qspi` SPI NOR bootloader updates<br>• Shared DWC3 / xHCI USB 3.0<br>• `k1-tsensor` thermal monitoring |
| **Tier 3 (Display / AI / Audio)** | SimpleFB/GOP (`#i`) → VOP2 + Mali-G610 (`#G` w/ offline-compiled `r9-gpui` Valhall shaders); **`#N` (`/dev/npu`) RKNN 6 TOPS NPU** for `r9-infer`; shared ES8388 audio (`i2c3` `0x11`) | `RvvImeBackend` (`smt.vmadot` 2 TOPS in-CPU IME) for `r9-infer`; optional SimpleFB/GOP (`#i`) 2D HDMI console; shared ES8388 audio |
