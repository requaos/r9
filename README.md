# r9

<p align="center">
  <img src="docs/img/r9_cockpit_headliner.jpg" alt="Cockpit operators reviewing a binder labeled PLAN R9" width="960">
</p>

**Plan 9 from Bell Labs, reimagined in Rust.**

r9 is a bootable, network-oriented operating system with an SMP kernel, a native Rust userland, and the authenticated `9P2000.aead` protocol. It runs on QEMU and on Raspberry Pi 4B hardware. Plan 9's per-process namespaces, file-oriented devices, `rfork`, and 9P protocol remain central; Rust programs can also use the [native standard-library port](sys/src/libstd_r9/README.md) and run as static ELF64 binaries.

Harvey is retired and archived read-only. Its remaining bootstrap inventory is carried in this checkout and documented in [sys/bootstrap/README.md](sys/bootstrap/README.md). **Native self-hosting is proven on aarch64**, including r9 rebuilding itself and Stage-1/Stage-2 `rustc` producing identical `rhello` binaries; some symmetric x86_64 live gates remain venue-pending. See the [documentation wiki](docs/README.md) and [self-hosting status](docs/development/self-hosting.md) for the current evidence boundary.

## Boot in QEMU

Install the [development requirements](#development-requirements), then run these commands from the checkout root. Nix builds the required kernel, initrd, firmware, and guest assets automatically.

```sh
# Enter the pinned development shell
nix develop

# ARM64 virt: boot, shell, namespaces, and process lifecycle
nix run .#boot-r9-smoke

# Force software emulation instead of the host accelerator
R9_ACCEL=tcg nix run .#boot-r9-smoke

# Boot the declarative desktop on the current host architecture
nix run .#boot-r9-desktop

# Boot the ARM64 installer medium
nix run .#boot-r9-installer
```

On an `x86_64-linux` host, the x86_64 `q35` guests are also available:

```sh
# x86_64 q35 smoke boot
nix run .#boot-r9-smoke-x64

# x86_64 installer medium
nix run .#boot-r9-installer-x64

# Native std and SMP/reclaim checks
nix run .#boot-r9-std-x64
nix run .#boot-r9-smp-stress-x64
nix run .#boot-r9-mem-pressure-x64
```

A successful ARM64 smoke run ends with `smoke-r9: ALL STAGES PASS`; its default serial log is `target/gates/smoke-r9/smoke-r9.log`. See [x64 gate venues](docs/r9-x64-gate-venues.md) for KVM/TCG and CI guidance, and [tag releases](docs/releases.md) for downloadable-image boot commands.

## Build an installer and write a bootable USB drive

On `x86_64-linux`, compose the installer medium from the release kernel, installer initrd, and the shared BIOS/EFI ISO builder:

```sh
# Resolve the three build products
KERNEL=$(nix build --no-link --print-out-paths .#kernel-x64-release)/kernel-x64.elf
INITRD=$(nix build --no-link --print-out-paths .#initrd-install-x64)/install.paq
ISO_BUILDER=$(nix build --no-link --print-out-paths .#iso-builder)/bin/r9-iso-builder

# Produce target/installer-x64/boot.iso with BIOS and EFI entries
mkdir -p target/installer-x64
"$ISO_BUILDER" "$KERNEL" "$PWD/target/installer-x64" \
  --efi "$INITRD" bootfs.paq
```

Test the image in QEMU:

```sh
qemu-system-x86_64 -M q35 -cpu qemu64 -m 1024 -smp 2 -accel tcg \
  -cdrom target/installer-x64/boot.iso -nic none -nographic
```

Then write it to a raw USB device. **This destroys the selected device. Confirm the device name with `lsblk` before running `dd`; do not select the host disk.**

```sh
sudo dd if=target/installer-x64/boot.iso of=/dev/sdX bs=4M conv=fsync status=progress
```

Replace `/dev/sdX` with the whole USB device, not a partition such as `/dev/sdX1`.

## Build PAQ/IMG files and physically boot Raspberry Pi 4B

The SD-card builder compiles the kernel into `kernel8.img`, stages VideoCore firmware and the Pi 4B DTB, optionally bundles `bootfs.paq` and an installer `root.img`, and writes a complete MBR/FAT32 SD image.

### Full offline installer SD image

```sh
nix run .#mk-rpi4-sdcard -- \
  --config raspi4b --installer full --fetch-firmware \
  --output target/r9-rpi4-full.img
```

The full installer carries its package set locally. The build also produces the installer package's `root.img` in the Nix store and bundles it as the card's Fossil root.

### Tiny network installer SD image

```sh
nix run .#mk-rpi4-sdcard -- \
  --config raspi4b --installer tiny --fetch-firmware \
  --output target/r9-rpi4-tiny.img
```

The tiny installer downloads and verifies selected packages from a signed `R9PKG01` source after networking is configured.

### Shell image with an explicit PAQ initrd

Build `bootfs.paq` separately, then include it in the SD image:

```sh
cargo xtask image --arch aarch64 --image bootfs

nix run .#mk-rpi4-sdcard -- \
  --config raspi4bshell \
  --initrd target/images/aarch64/bootfs.paq \
  --fetch-firmware \
  --output target/r9-rpi4-shell.img
```

`--fetch-firmware` downloads `start4.elf`, `fixup4.dat`, the Pi 4B DTB, and available BCM43455 Wi-Fi blobs. If Wi-Fi blobs are unavailable, the image still boots with Ethernet only. Use `--firmware-dir` or `--wifi-firmware-dir` to supply them explicitly.

### Flash the SD card

The builder can smart-flash directly by adding `--flash /dev/diskN` on macOS or `--flash /dev/sdX`/`--flash /dev/mmcblkN` on Linux. It refuses known host-root devices. Alternatively, flash the image produced above manually.

macOS:

```sh
diskutil unmountDisk /dev/diskN
sudo dd if=target/r9-rpi4-full.img of=/dev/rdiskN bs=4m status=progress
```

Linux:

```sh
sudo dd if=target/r9-rpi4-full.img of=/dev/sdX bs=4M conv=fsync status=progress
```

**These operations erase the selected SD card or raw device. Verify the device carefully.** Insert the card, connect a 3.3 V serial adapter to GPIO 14 (TX), GPIO 15 (RX), and GND at **115200 8N1**, then power on the Pi. The [installer and provisioning guide](docs/installer/README.md) covers the wizard, recovery generation, networking, and mesh enrollment.

## Foundational technologies

r9 preserves Plan 9's useful system boundaries rather than reproducing its implementation language or build system:

- **Namespaces and channels.** Each process receives a configurable view of file-oriented resources. Devices and remote filesystems are accessed through the same operations.
- **9P and mount clients.** `devmnt` carries requests to local or remote servers. Compound and stream operations reduce round trips and support larger transfers.
- **`rfork` and process semantics.** Namespace, file-table, and memory-sharing choices follow Plan 9's process model rather than POSIX emulation.
- **PAQFS, Fossil, and Venti.** PAQFS provides compact boot archives, Fossil provides the mutable filesystem, and Venti stores content addressed by BLAKE3 scores.
- **Rust and native `std`.** The kernel uses `no_std`; user programs can use the native `std` overlay and static ELF64 binaries.
- **Reproducible Nix builds.** The flake pins the Rust toolchain, QEMU, firmware tools, image builders, and development shells.

A typical file operation crosses the same namespace and protocol boundaries whether the resource is local or remote:

```mermaid
sequenceDiagram
    participant P as Process
    participant N as Namespace
    participant M as Mount client
    participant S as File server
    P->>N: walk / open / read
    N->>M: channel operation
    M->>S: 9P request
    S-->>M: 9P reply
    M-->>P: handle, bytes, or pages
    Note over P,S: The process sees files; transport and storage stay behind the namespace
```

PAQFS supplies the early boot filesystem without requiring a writable disk. Configured systems can then move onto a persistent Fossil/Venti root through `r9-bootstrap` and `r9-rebuild`.

## Novel technologies

### Authenticated, lane-separated 9P2000.aead

A `Noise_IKpsk2` exchange establishes a session whose keys are separated by direction, lane, and generation. Control, Metadata, and BulkPage traffic have independent sequence spaces. A 16-byte keyed-BLAKE3 Header MAC is checked before payload allocation; a 32-byte Payload MAC is checked before a body is accepted. Page chunks use independent ChaCha20 counters, allowing sealed BulkPage pages to be staged and decrypted on demand.

```mermaid
sequenceDiagram
    participant U as Process
    participant M as devmnt
    participant S as exportfs
    participant F as Fault handler
    U->>M: execute a mounted file
    M->>S: Noise_IKpsk2 + Tversion
    Note over M,S: Derive direction/lane/generation keys
    M->>S: Twalk / Topen on Metadata
    S-->>M: Handle and volatility metadata
    M->>S: Tread / Tstream on BulkPage
    Note over S: Verify Header MAC, then Payload MAC
    S-->>M: Sealed page chunks
    Note over M: Authenticate before publishing a SealedPageTicket
    M->>M: Stage ciphertext and ticket
    U->>F: First access faults the page
    F->>M: Request materialization
    M->>F: Decrypt at counter 1 + 64*i and commit
    F-->>U: Mapped plaintext page
```

The implementation is split across [crypto lanes](crypto/src/lane.rs), [channel transport](port/src/chan/transport.rs), the [mount client](port/src/devmnt.rs), the [sealed pager](ds/src/aead_pager.rs), and the [ARM64](aarch64/src/aead_fault.rs) and [x86_64](x86_64/src/aead_fault.rs) fault handlers. The normative protocol is in [.planning/rfc-9p2000-aead.md](.planning/rfc-9p2000-aead.md).

### TPHT: succinct concurrent hash tables

TPHT uses Feistel mixing and quotienting to keep the common lookup path short. A bucket has a 64-byte home header with 16 slots; tiny pointers refer into a flat value arena, and overflow moves to chained banks.

```mermaid
flowchart LR
    K["Full key"] --> F["Feistel mix + quotient"]
    F --> H["64-byte home header"]
    H --> S["16 home slots"]
    S -->|tiny pointer| A["Flat value arena"]
    S -->|spill| O["Chained overflow banks"]
```

The implementation and sizing rules are in [ds/src/tpht](ds/src/tpht/). The page cache and other concurrent caches use the frame-backed storage variants.

### Generational slabs and FID handles

The FID table uses sharded, flat arrays of 64-byte seqlock slots. Readers validate the generation and take a consistent snapshot without taking the shard's writer lock. An 8-byte `StatefulHandle` identifies the slot, generation, shard, flags, and epoch.

```mermaid
flowchart TB
    H["8-byte StatefulHandle"] --> F["slot_idx:u16 | gen:u16 | shard_id:u8 | flags:u8 | epoch:u16"]
    F --> S["64-byte slab slot"]
    S --> W["8-byte seqlock state"]
    S --> P["56-byte FidEntry payload"]
    W --> B["WRITING | OCCUPIED | generation:16 bits | sequence:46 bits"]
```

See [ds/src/slab.rs](ds/src/slab.rs) and [port/src/fid.rs](port/src/fid.rs). A clunk scrubs the payload and advances the generation, so a stale handle fails validation instead of aliasing a reused FID.

### Roaring bitmaps

The hand-written Roaring implementation splits a `u32` value into a high-16-bit chunk key and a low-16-bit container value. Containers change representation as density changes: sorted arrays up to 4,096 values, 8 KiB bitmap containers, or run-length pairs.

```mermaid
flowchart LR
    V["u32 value"] --> K["high 16 bits: chunk key"]
    V --> L["low 16 bits: container value"]
    K --> C["Chunk container"]
    L --> C
    C --> A["Array: at most 4096 values"]
    C --> B["Bitmap: 8192 bytes"]
    C --> R["Run: start/length pairs"]
```

Roaring sets track physical-page pools, slab allocation state, leaseholder sets, and other sparse integer sets. See [ds/src/roaring.rs](ds/src/roaring.rs) and [port/src/palloc.rs](port/src/palloc.rs).

### Other current work

- **Lease coherence and union mounts.** Inline reader sets spill to Roaring sets; revocation fences unresponsive clients without dropping the pooled connection. Union lookup caches routes and handles degraded peers.
- **Live migration.** Process state, dirty pages, and sealed frames move between nodes with architecture-specific recovery paths.
- **Identity and federation.** Canonical `R9CRED` credentials, `domctl`, unified full-width RBAC policies, and Roads federation provide authenticated peers and scoped permissions.
- **Declarative systems.** `r9-nixcfg`, `r9-rebuild`, `r9pkgs`, and the installer describe generations, services, packages, and desktop layouts.
- **Desktop and terminal.** Native `rio`, V3D/VirtIO graphics, and `r9term` provide local and remote interactive environments.

See [HowItWorks.md](HowItWorks.md) for the implementation tour and [UNSAFE-AUDIT.md](UNSAFE-AUDIT.md) for the low-level safety boundary.

## Development requirements

Supported development hosts are `aarch64-darwin`, `aarch64-linux`, and `x86_64-linux`. Nix supplies the pinned `nightly-2026-01-30` Rust toolchain, `rust-src`, Clippy, LLVM tools, QEMU, device-tree tools, archive/image utilities, and gate dependencies. A separate system Rust installation is not required.

Install Nix with the [Determinate Nix Installer](https://determinate.systems/install):

```sh
curl -fsSL https://install.determinate.systems/nix | sh -s -- install
```

References:

- [Determinate documentation](https://docs.determinate.systems/)
- [Determinate Nix installation guide](https://determinate.systems/install)
- [Determinate Nix Installer source and platform notes](https://github.com/DeterminateSystems/nix-installer)

Enable `nix-command` and `flakes` if your installation does not enable them already:

```sh
nix --extra-experimental-features 'nix-command flakes' flake show
```

The x86_64 ISO/USB builder is available on `x86_64-linux`. The Raspberry Pi image builder is available on all three development hosts. Some x86_64 QEMU apps are exposed only on `x86_64-linux`; ARM64 guests can be emulated on the other hosts.

## Begin development and build locally

```sh
git clone https://github.com/requaos/r9.git
cd r9
nix develop

# Build kernels and native programs
cargo xtask build --arch aarch64 --config virtshell
cargo xtask build --arch x86-64 --config q35cpu
cargo xtask std --arch aarch64 --program rhello
cargo xtask std --arch x86-64 --program rhello

# Run the main host checks
cargo xtask check
cargo xtask clippy
cargo xtask test

# Focused protocol and userland suites
cargo xtask test-9p
cargo xtask test-user

# Additional local validation
cargo xtask ureg-check
cargo xtask rfork-header --check
nix flake check --no-build
```

Use `cargo xtask help` or `cargo xtask <command> --help` for the complete command interface. Image assembly resolves inputs under `sys/bootstrap` and builds [r9-mkpaqfs](tools/r9-mkpaqfs/) on demand; `--mkpaqfs <path>` overrides the archive writer.

Useful references while developing:

- [HowItWorks.md](HowItWorks.md)
- [9P2000.aead RFC](.planning/rfc-9p2000-aead.md)
- [Installer guide](docs/installer/README.md)
- [Release builds](docs/releases.md)
- [UNSAFE-AUDIT.md](UNSAFE-AUDIT.md)
- [Native std results](sys/src/libstd_r9/upstream/RESULTS.md)

## Flake app and package matrix

The following matrix is generated from `nix eval` against this checkout. Run an app with `nix run .#<app>` and build a package with `nix build .#<package>`.

#### `aarch64-darwin`

36 apps and 21 packages. Development shells: `default`, `release-iso`. Checks: `venus-oracle`.

| Nix apps | Nix packages |
|---|---|
| `boot-r9` | `domctl` |
| `boot-r9-bootstrap` | `initrd-fossil-a64` |
| `boot-r9-cpu` | `initrd-fossil-x64` |
| `boot-r9-desktop` | `initrd-install-a64` |
| `boot-r9-desktop-a64` | `initrd-install-x64` |
| `boot-r9-fossil-root` | `kernel-virt` |
| `boot-r9-installer` | `kernel-virt-cpu` |
| `boot-r9-mem-pressure` | `kernel-virt-desktop-debug` |
| `boot-r9-mesh-discovery-a64` | `kernel-virt-desktop-release` |
| `boot-r9-mesh-three-vm-vde-a64` | `kernel-virt-release` |
| `boot-r9-mesh-three-vm-vde-star-a64` | `mk-rpi4-sdcard` |
| `boot-r9-mesh-two-vm-a64` | `mk-rpi4-sdcard-darwin` |
| `boot-r9-mesh-two-vm-stream-a64` | `qemu-virgl` |
| `boot-r9-mesh-two-vm-stream-crl-a64` | `r9-authdomain-gen` |
| `boot-r9-mesh-two-vm-stream-rekey-a64` | `r9-mkpaqfs` |
| `boot-r9-mesh-two-vm-vmnet-a64` | `r9-vm` |
| `boot-r9-net-smoke` | `r9term` |
| `boot-r9-r9pkgs-switch` | `r9term-aarch64-darwin` |
| `boot-r9-sd` | `rpi4b-installer-full` |
| `boot-r9-smoke` | `rpi4b-installer-tiny` |
| `boot-r9-smoke-release` | `venus-oracle` |
| `boot-r9-smp-stress` |  |
| `boot-r9-std-a64` |  |
| `boot-r9-std-suite-a64` |  |
| `boot-r9-swap` |  |
| `boot-r9-swap-tier2` |  |
| `boot-r9-tier1` |  |
| `boot-virt` |  |
| `build` |  |
| `default` |  |
| `gfx05-a64` |  |
| `mk-rpi4-sdcard` |  |
| `mk-rpi4-sdcard-darwin` |  |
| `r9-vm` |  |
| `r9term` |  |
| `r9term-aarch64-darwin` |  |

#### `aarch64-linux`

36 apps and 24 packages. Development shells: `default`, `release-iso`. Checks: `venus-oracle`.

| Nix apps | Nix packages |
|---|---|
| `boot-r9` | `domctl` |
| `boot-r9-bootstrap` | `initrd-fossil-a64` |
| `boot-r9-cpu` | `initrd-fossil-x64` |
| `boot-r9-desktop` | `initrd-install-a64` |
| `boot-r9-desktop-a64` | `initrd-install-x64` |
| `boot-r9-fossil-root` | `kernel-q35-desktop-release` |
| `boot-r9-installer` | `kernel-virt` |
| `boot-r9-mem-pressure` | `kernel-virt-cpu` |
| `boot-r9-mesh-discovery-a64` | `kernel-virt-desktop-debug` |
| `boot-r9-mesh-three-vm-vde-a64` | `kernel-virt-desktop-release` |
| `boot-r9-mesh-three-vm-vde-star-a64` | `kernel-virt-release` |
| `boot-r9-mesh-two-vm-a64` | `kernel-x64` |
| `boot-r9-mesh-two-vm-stream-a64` | `kernel-x64-release` |
| `boot-r9-mesh-two-vm-stream-crl-a64` | `mk-rpi4-sdcard` |
| `boot-r9-mesh-two-vm-stream-rekey-a64` | `mk-rpi4-sdcard-linux` |
| `boot-r9-net-smoke` | `netdev-args` |
| `boot-r9-r9pkgs-switch` | `r9-authdomain-gen` |
| `boot-r9-sd` | `r9-mkpaqfs` |
| `boot-r9-smoke` | `r9-vm` |
| `boot-r9-smoke-release` | `r9term` |
| `boot-r9-smp-stress` | `r9term-aarch64-linux` |
| `boot-r9-std-a64` | `rpi4b-installer-full` |
| `boot-r9-std-suite-a64` | `rpi4b-installer-tiny` |
| `boot-r9-swap` | `venus-oracle` |
| `boot-r9-swap-tier2` |  |
| `boot-r9-tier1` |  |
| `boot-virt` |  |
| `build` |  |
| `default` |  |
| `gfx05-a64` |  |
| `mk-rpi4-sdcard` |  |
| `mk-rpi4-sdcard-linux` |  |
| `net-doctor` |  |
| `r9-vm` |  |
| `r9term` |  |
| `r9term-aarch64-linux` |  |

#### `x86_64-linux`

71 apps and 26 packages. Development shells: `default`, `release-iso`. Checks: `venus-oracle`.

| Nix apps | Nix packages |
|---|---|
| `boot-r9` | `boot-iso` |
| `boot-r9-auth-x64` | `domctl` |
| `boot-r9-bootstrap` | `initrd-fossil-a64` |
| `boot-r9-bootstrap-x64` | `initrd-fossil-x64` |
| `boot-r9-churn-x64` | `initrd-install-a64` |
| `boot-r9-cpu` | `initrd-install-x64` |
| `boot-r9-cpu-session-x64` | `iso-builder` |
| `boot-r9-desktop` | `kernel-q35-desktop-release` |
| `boot-r9-desktop-a64` | `kernel-virt` |
| `boot-r9-desktop-x64` | `kernel-virt-cpu` |
| `boot-r9-fossil-root` | `kernel-virt-desktop-debug` |
| `boot-r9-fossil-root-uefi-x64` | `kernel-virt-desktop-release` |
| `boot-r9-fossil-root-x64` | `kernel-virt-release` |
| `boot-r9-installer` | `kernel-x64` |
| `boot-r9-installer-x64` | `kernel-x64-release` |
| `boot-r9-large-memory-x64` | `mk-rpi4-sdcard` |
| `boot-r9-legacy-9p-x64` | `mk-rpi4-sdcard-linux` |
| `boot-r9-mem-pressure` | `netdev-args` |
| `boot-r9-mem-pressure-x64` | `r9-authdomain-gen` |
| `boot-r9-mesh-discovery-a64` | `r9-mkpaqfs` |
| `boot-r9-mesh-discovery-x64` | `r9-vm` |
| `boot-r9-mesh-three-vm-vde-a64` | `r9term` |
| `boot-r9-mesh-three-vm-vde-star-a64` | `r9term-x86_64-linux` |
| `boot-r9-mesh-two-vm-a64` | `rpi4b-installer-full` |
| `boot-r9-mesh-two-vm-stream-a64` | `rpi4b-installer-tiny` |
| `boot-r9-mesh-two-vm-stream-crl-a64` | `venus-oracle` |
| `boot-r9-mesh-two-vm-stream-rekey-a64` |  |
| `boot-r9-mesh-two-vm-x64` |  |
| `boot-r9-net-smoke` |  |
| `boot-r9-net-smoke-heap-growth-x64` |  |
| `boot-r9-net-smoke-high-bar-x64` |  |
| `boot-r9-net-smoke-high-frames-x64` |  |
| `boot-r9-net-smoke-iommu-x64` |  |
| `boot-r9-net-smoke-uefi-x64` |  |
| `boot-r9-net-smoke-x64` |  |
| `boot-r9-net-soak-x64` |  |
| `boot-r9-r9pkgs-switch` |  |
| `boot-r9-r9pkgs-switch-x64` |  |
| `boot-r9-sd` |  |
| `boot-r9-sd-high-frames-x64` |  |
| `boot-r9-sd-x64` |  |
| `boot-r9-services-x64` |  |
| `boot-r9-smoke` |  |
| `boot-r9-smoke-release` |  |
| `boot-r9-smoke-x64` |  |
| `boot-r9-smoke-x64-release` |  |
| `boot-r9-smp-stress` |  |
| `boot-r9-smp-stress-x64` |  |
| `boot-r9-std-a64` |  |
| `boot-r9-std-suite-a64` |  |
| `boot-r9-std-suite-x64` |  |
| `boot-r9-std-x64` |  |
| `boot-r9-stress-x64` |  |
| `boot-r9-swap` |  |
| `boot-r9-swap-tier2` |  |
| `boot-r9-swap-tier2-x64` |  |
| `boot-r9-swap-x64` |  |
| `boot-r9-tier1` |  |
| `boot-r9-tier1-x64` |  |
| `boot-r9-venti-scale-x64` |  |
| `boot-r9-x64` |  |
| `boot-virt` |  |
| `build` |  |
| `default` |  |
| `gfx05-a64` |  |
| `mk-rpi4-sdcard` |  |
| `mk-rpi4-sdcard-linux` |  |
| `net-doctor` |  |
| `r9-vm` |  |
| `r9term` |  |
| `r9term-x86_64-linux` |  |
