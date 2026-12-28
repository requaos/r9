# Development with Nix

> **Status:** Current implementation; runtime and verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The development flake, xtask boundary, launch system, release entry points, and experiment venues. This is not a generated package or option inventory.

The root [flake](../../flake.nix) supplies the development environment, pure package builds, image builders, and runnable gates. [xtask](../../xtask/src/main.rs) is the Rust build and test driver used both directly by developers and inside those Nix derivations.

## Supported hosts and pinned inputs

The flake explicitly supports three development hosts. Intel macOS is deliberately outside the project scope.

| Host | Current development and QEMU surface |
|---|---|
| `aarch64-darwin` | Pinned toolchain and QEMU, aarch64 guests with HVF or TCG, the Cocoa/Metal/VirGL QEMU package, Raspberry Pi SD images, and native `r9term`. x86_64 ISO/q35 apps are not exposed. |
| `aarch64-linux` | Pinned toolchain and QEMU, aarch64 guests with TCG, Linux gate utilities, Raspberry Pi SD images, and native `r9term`. The full q35 ISO application set is exposed only on `x86_64-linux`. |
| `x86_64-linux` | aarch64 guests with TCG, x86_64 q35 guests with KVM or TCG, the BIOS/EFI ISO builder, and the complete x86_64 gate surface. |

The `r9-vm` launcher rejects riscv64 as a QEMU target: Orange Pi RV2 is a bare-metal path. The riscv64 kernel still has an xtask build lane and a separate [QEMU smoke script](../../gates/riscv64/boot-smoke.sh); neither fact creates an `r9-vm` venue or physical-board evidence.

[`rust-toolchain.toml`](../../rust-toolchain.toml) is the single source of truth for the Rust pin:

- channel `nightly-2026-01-30`;
- components `rustfmt`, `rust-src`, `clippy`, and `llvm-tools`;
- targets `aarch64-unknown-none`, `riscv64gc-unknown-none-elf`, and `x86_64-unknown-none`.

The flake reads that file through `rust-overlay`; it does not restate the channel, components, or targets. `flake.lock` pins nixpkgs and the overlay. The default devshell adds QEMU, device-tree tools, and host-specific ISO/gate utilities. Miri uses a separate toolchain derivation with `miri` added, so running Miri does not change the kernel toolchain store path.

## Nix versus xtask

| Layer | Responsibility | Purity and outputs |
|---|---|---|
| **Nix flake** | Supplies the pinned toolchain and host tools; builds kernels, initrds, ISOs, Fossil images, host utilities, and `r9term`; exposes apps and checks. | Package derivations use locked dependency vendors and offline Cargo builds. Products are Nix store paths. |
| **`cargo xtask`** | Builds kernels and std programs, assembles manifest images, runs host suites and standalone boot tests, publishes packages, and drives full/mesh gate tiers. | Direct use writes familiar `target/` trees and depends on the active development shell. It is not, by itself, a hermetic build. |
| **`r9-vm` and flake apps** | Evaluate a launch configuration, build only its named supply, compose firmware inputs, and drive live QEMU scenarios. | Runtime launch is intentionally impure: it reads a configuration and environment, writes captures, and runs QEMU. The packages it requests remain ordinary Nix builds. |

The two layers are complementary rather than competing build systems. Kernel derivations in `flake.nix` invoke `cargo xtask build`; image derivations invoke the same xtask image/std engine used locally. Running xtask directly is convenient for iteration. Running a Nix package or app makes the supply explicit and reproducible.

A Git flake sees tracked or staged source files. Stage intended changes before relying on a flake app to test them.

## Pure builds and images

### Dependency and kernel builds

`cargoDepsFor` joins locked vendors from the root `Cargo.lock`, the pinned toolchain's `rust-src` library lockfile, and `tools/r9-mkpaqfs/Cargo.lock`. Kernel derivations use those vendors with `cargoSetupHook`, so sandboxed `-Z build-std` builds do not fetch crates. The toolchain's `llvm-objcopy` is selected explicitly unless an absolute `OBJCOPY` override is supplied.

Useful package entry points include `kernel-virt`, `kernel-virt-release`, `kernel-x64`, `kernel-x64-release`, desktop kernels, the Orange Pi RV2 kernel, `r9-mkpaqfs`, `r9-authdomain-gen`, `domctl`, and `r9term`. Availability follows the host table above; do not assume an attribute exists on every system.

On `x86_64-linux`, `boot-iso` is a **pure derivation**, not a fixed-output derivation with a wired hash. The shared `r9-iso-builder` stages a fully stripped kernel, uses the committed GRUB template, pins ISO timestamps and volume identity, and can add the EFI entry beside BIOS boot. CI builds this package on every main-branch push and pull request, making ISO buildability a per-change check.

### `r9Image`: configuration to Fossil root

[`nix/launch/image.nix`](../../nix/launch/image.nix) turns an r9 Nix configuration into a derivation containing:

- `root.img`, a Fossil root packed with `mkfossil --verify`;
- `index.img` when the configuration names a separate index device;
- `meta.json`, describing the image's architecture, profile, closure, key, and index inputs.

The builder evaluates the configuration's package/source closure, publishes a signed R9PKG01 index and Venti blobs, stages the base manifest and configuration, and runs host `r9-rebuild` against the staged root. A missing package blob therefore fails the **image build**, rather than becoming a surprise at boot. A fixed epoch and development signing seed make identical inputs reproducible; this is not a production signing policy.

`r9Image` is a callable flake output, not a package name. Most users reach it through `r9-vm` or an installer package rather than invoking it directly.

### Checks are not the whole test suite

`nix flake check --no-build` evaluates the flake without building its checks. A full `nix flake check` builds the declared `venus-oracle` host check on each supported system. It does **not** run every QEMU app, physical-board test, self-hosting bootstrap, or minimega experiment. See [Testing and CI](testing-and-ci.md) for those separate evidence classes.

## The launch and venue system

The launch base separates **what boots** from **where it boots**:

- A node module under `gates/nix/` or `nix/profiles/` describes the guest: architecture, kernel profile, root, packages, services, and activation.
- A [`venue`](../../nix/launch/venue.nix) describes the host-side machine: accelerator, CPU, memory, firmware, display/GPU, network, disks, persistence, drivers, required capture strings, and timeouts. Venue options are host-only; they are not mirrored into the guest's Rust configuration schema.

[`r9-vm`](../../nix/launch/r9-vm.sh) evaluates [`plan.nix`](../../nix/launch/plan.nix), writes `plan.json` and `qemu.argv`, builds only the kernel/initrd/ISO/image attributes named by that plan, composes the ISO or patched DTB, and drives the boots through the shared expect prelude. It checks that the built store paths still match the plan, catching a tree that moved during the run. Multi-guest plans additionally coordinate per-node disks and `slirp-hostfwd`, QEMU stream, VDE, or macOS `vmnet` links.

Most `boot-r9-*` apps are thin aliases for `r9-vm` plus a committed configuration. Their app names and gate pass markers are stable even though the implementation now shares the launcher.

Useful venue defaults and constraints:

- `accel = "tcg"` and `smp = 2` are the defaults. TCG uses `qemu64` on x86_64 and `cortex-a72` on aarch64; KVM/HVF use the host CPU model.
- The common launcher accepts KVM on `x86_64-linux`, HVF on `aarch64-darwin`, and TCG on all supported hosts. An unsupported accelerator/host pair is an evaluation error, not a silent downgrade.
- A fresh root copy is used per boot by default. `persistRoot` shares a copy across boots in one series; `rootInPlace` boots a named image itself. Data disks begin at PCI slot 4, after the root at slot 3.
- `--print` writes and prints the plan and QEMU arguments without building supply or booting. It is the right first check for a new configuration.

## Common commands

Run these from the checkout root. Commands with x86_64 ISO/q35 products require `x86_64-linux`; aarch64 apps can use TCG on any supported host.

```sh
# Enter the pinned shell and inspect the active toolchain
nix develop
rustc --version

# Direct xtask development builds
cargo xtask build --arch aarch64 --config virtshell
cargo xtask build --arch x86-64 --config q35cpu
cargo xtask std --arch aarch64 --program rhello
cargo xtask image --arch aarch64 --image bootfs

# Nix-supplied builds
nix run .#build -- --config virtshell
nix build .#kernel-virt .#kernel-virt-release
nix build .#r9-mkpaqfs

# x86_64-linux only
nix build .#kernel-x64-release .#boot-iso

# Standalone QEMU smoke and desktop apps
R9_ACCEL=tcg nix run .#boot-r9-smoke
R9_ACCEL=hvf nix run .#boot-r9-smoke       # aarch64-darwin
R9_ACCEL=kvm nix run .#boot-r9-smoke-x64   # x86_64-linux with /dev/kvm
nix run .#boot-r9-desktop

# Inspect a launch without building or booting it
nix run .#r9-vm -- --print gates/nix/smoke-a64.nix

# Full moved gate tiers (their app lists target Linux flake systems)
cargo xtask gate --arch aarch64 --full
cargo xtask gate --arch x86-64 --full

# Evaluation only, or the declared host checks
nix flake check --no-build
nix flake check
```

`cargo xtask gate` without `--full` or a mesh selector is intentionally an error: the old quick drawterm gate is retired. Use `cargo xtask <command> --help` for the complete interface rather than relying on a copied option table.

## Releases

The [release workflow](../../.github/workflows/release.yml) runs on every pushed tag, including tags containing `/`. Its independent jobs produce:

1. `r9-x86_64.iso` and `r9-aarch64.iso`, each with a release kernel and boot filesystem;
2. macOS aarch64 and Linux x86_64 `r9term` packages;
3. an Android package, explicitly named unsigned when no release keystore is configured.

Both ISOs are boot-smoked before upload. Publication requires all five assets and writes `SHA256SUMS`; no partial release is published by the final job. See [Tag releases](../releases.md) for the exact standalone QEMU commands, firmware requirements, Android signing behavior, and checksum verification.

## Standalone QEMU, experiments, and physical evidence

Standalone QEMU apps are current implementation. A named app, architecture, accelerator, capture, and pass marker can provide **QEMU evidence**, but it is not minimega or physical evidence.

The [unified minimega harness](../minimega-experiments/README.md) and [experiment catalog](../experiments/minimega/README.md) are **planning only** in this tree: there is no `gates/minimega/` implementation or `mm-*` flake surface. Their proposed native `cc` path requires RON/gob interoperability. The existing private r9-cc NDJSON/MMCC framing belongs to standalone QEMU harnesses and must not be presented as native minimega compatibility.

Physical runs require their own named board, device, backend, and retained run evidence. Raspberry Pi 4B image creation and Orange Pi RV2 bare-metal work do not become physical proof merely because their kernels build or a QEMU smoke passes. Conversely, a missing minimega harness does not invalidate a properly recorded standalone QEMU or physical result.

For self-compilation rather than host-cross-built development, see [Self-hosting](self-hosting.md).
