---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# Technology Stack

**Analysis Date:** 2026-11-30

r9 is a `no_std` Rust reimplementation of the Plan 9 kernel, organised as a 7-crate cargo workspace
(`Cargo.toml` members: `aarch64`, `x86_64`, `port`, `riscv64`, `xtask`, `crypto`, `ds`). It boots
Harvey's C Plan 9 userland (and, since Phase 9, Rust `std` programs) under QEMU. Everything host-side
— toolchain, QEMU, GRUB, the Harvey userland build, the boot gates — is supplied by one Nix flake
(`flake.nix`) and driven by the `cargo xtask` task runner (`xtask/src/main.rs`).

## Languages

**Primary:**
- **Rust, edition 2024** — every crate (`[package] edition = "2024"`). Two distinct dialects:
  - `no_std` kernel code: `port/`, `x86_64/`, `aarch64/`, `riscv64/`, `crypto/`, `ds/`. Built with
    `-Z build-std=core,alloc`, `panic = "abort"`, custom bare-metal target specs in `lib/*.json`,
    no FP/SIMD (`-mmx,-sse,+soft-float` on x86_64; `-neon,-fp-armv8` on aarch64).
  - host `std` code: `xtask/` (Unix-only — it uses `std::os::unix::net::UnixStream` and
    `CommandExt::process_group`), the kernel crates' host tests (`port/tests/*.rs`, inline
    `#[cfg(test)]` modules in 97 files), and the userland programs under
    `sys/src/libstd_r9/examples/` (each a separate cargo workspace of its own).
- **Toolchain**: pinned in `rust-toolchain.toml` — channel `nightly-2026-01-30` (1.95.0-nightly per
  `HowItWorks.md`), components `rustfmt`, `rust-src`, `clippy`, `llvm-tools`; targets
  `aarch64-unknown-none`, `riscv64gc-unknown-none-elf`, `x86_64-unknown-none`. `rust-src` is required
  (not optional): both `-Z build-std` and the `std` overlay (`cargo xtask std`) read the toolchain's
  `library/` sources from it.

**Secondary:**
- **Assembly (`.S`, `global_asm!`, `asm!`)** — boot entry and context-switch floors:
  `aarch64/src/l.S`, `aarch64/src/trap.S`, `aarch64/src/swtch.S`, `x86_64/src/l.S`,
  `x86_64/src/ap_trampoline.S`, `x86_64/src/swtch.rs`, `riscv64/src/l.S`. `asm!` is confined to
  the floor modules (`trap.rs`, `swtch.rs`, `vm.rs`, `pre_mmu/`, `main.rs`) — `UNSAFE-AUDIT.md` is
  the inventory.
- **Nix** — `flake.nix` (1390 lines: packages, apps, devShell, checks, `lib.bootIso`) and the six
  Harvey supply derivations `nix/harvey/{build-env,tree-arm64,tree-amd64,reference,mkpaqfs,authdomain-gen}.nix`.
- **Bash** — 23 flake app bodies in `nix/gates/*.sh`, the inline `writeShellApplication` scripts in
  `flake.nix` (`r9-iso-builder`, `r9-build`, `r9-boot-virt`), and the two KVM helper scripts
  `scripts/kvm-ap-debug.sh`, `scripts/kvm-evidence.sh`.
- **Tcl / expect** — the boot gate drivers: `gates/aarch64/*.expect` (7) and `gates/x86_64/*.expect` (14).
  All automated boot verification is expect scripts asserting serial-console markers; there is no
  Rust integration-test harness for boots (the exception is the in-process `cargo xtask boot-test`,
  which speaks to QEMU over a Unix serial socket from `xtask/src/main.rs`).
- **C (host, minimal)** — exactly one r9-authored C file, `nix/gates/host-echo.c` (a TCP echo peer,
  compiled with `cc -O2` by a `stdenv` derivation in `flake.nix`). All other C compiled by the flake
  is Harvey donor source, not r9 source.
- **TOML (data, not code)** — machine profiles `<arch>/lib/config_<name>.toml` and image manifests
  `xtask/manifests/{amd64,arm64}/*.toml`, both parsed by `xtask/src/config.rs` / `xtask/src/image.rs`.
- **Linker scripts** — `x86_64/lib/kernel.ld`, `aarch64/lib/kernel.ld`, `riscv64/lib/kernel.ld`
  (kernel; `${ARCH}`/`${LOAD-ADDRESS}` placeholders are substituted by `xtask/src/config.rs:apply_link`)
  and `sys/src/libstd_r9/ld/x86_64-r9-user.ld` (userland).
- **Device tree** — committed source+blob pairs `aarch64/lib/*.{dts,dtb}` (Pi 3B/4B, `virt` GICv2/v3,
  a low-ECAM variant); regenerated with `qemu-system-aarch64 -machine dumpdtb=` + `dtc`.
- **YAML** — `.github/workflows/gates.yml`, `.github/workflows/xtask.yml`.

## Runtime

**Environment:**
- **Kernel target**: none — freestanding. Entry is `<arch>/src/l.S` → `main.rs`; the kernel links
  `core`+`alloc` only and supplies its own heap (`port/src/allocator.rs`, `port/src/globalalloc.rs`),
  console (`port/src/devcons.rs`), and 9P/`/net` stack (`port/src/devmnt.rs`, `port/src/devip/`).
- **Host tooling**: runs on the host's Rust `std`; xtask spawns external programs by name
  (`cargo`, `rustc`, `rustup`, `llvm-objcopy`, `gzip`, `fdtput`, `grub-mkrescue`, `objcopy`,
  `qemu-system-{x86_64,aarch64,riscv64}`, `expect`, `nix`, `sha256sum`/`shasum`, `kill`).
- **QEMU** is the execution substrate for every gate: `qemu-system-x86_64` (`-M q35`), `qemu-system-aarch64`
  (`-M virt,gic-version=2|3`, `-M raspi3b`, `-M raspi4b`), `qemu-system-riscv64` (`-M virt`).
  Sourced from nixpkgs (`pkgs.qemu`), not pinned by this repo; `HowItWorks.md` records behaviour
  measured on qemu 11.1.2. `QEMU` env var overrides the binary name (`xtask/src/lib.rs:Arch::qemu_system`).

**Package Manager:**
- **cargo** — `Cargo.lock` present (lockfile format `version = 4`, 107 packages, 7 path packages).
  Resolver `resolver = "2"`. Alias `xtask = "run --package xtask --"` in `.cargo/config.toml`.
- **Nix (flakes)** — `flake.lock` present (`version: 7`): `nixpkgs` = `NixOS/nixpkgs` ref
  `nixos-unstable` rev `1c89083e451e891152365b799595cf7790a43325`; `rust-overlay` = `oxalica/rust-overlay`
  rev `c85ccd343087c57da6021cafa1647142ad03e32e`; `harvey` = `requaos/harvey` rev
  `c697666ba315f137ca2fd11768f835d04bd9f018` (see INTEGRATIONS.md). Systems: `aarch64-darwin`,
  `aarch64-linux`, `x86_64-linux` (Intel Mac deliberately excluded).
- **rustup (optional)** — the non-Nix path; `rust-toolchain.toml` drives it. The Nix devshell
  supplies the same toolchain via `rust-bin.fromRustupToolchainFile` with no rustup (xtask tolerates
  rustup's absence: `xtask/src/main.rs:RustupState`).

**Custom target specs (the kernel's real "runtime" definition):**
- `lib/x86_64-unknown-none-elf.json` — `code-model: kernel`, static, `rust-lld` (`ld.lld`), redzone
  disabled, frame-pointer always, `panic-strategy: abort`, `features: -mmx,-sse,+soft-float`,
  `rustc-abi: x86-softfloat`.
- `lib/aarch64-unknown-none-elf.json` — `relocation-model: pie`, `features: +strict-align,-neon,-fp-armv8,+el3`, `rust-lld`.
- `lib/riscv64-unknown-none-elf.json` — the riscv64 leg.
- `sys/src/libstd_r9/targets/x86_64-unknown-r9.json` — the userland target: `"os": "r9"`, static,
  `panic-strategy: abort`, `has-thread-local: false`, SSE on (`+mmx,+sse,+sse2,+fxsr`).

**Cargo profiles (`Cargo.toml`):** `[profile.dev] panic = "abort", opt-level = 1`;
`[profile.release] panic = "abort"`. The shipped/gated kernel artifacts are **debug** builds
(`flake.nix` `kernel-virt`, `kernel-x64`, `kernel-virt-cpu` run `cargo xtask build` without `--release`).

## Frameworks

**Core:**
- None. There is no async runtime, no embedded HAL crate, no allocator crate, no `embassy`/`virtio-drivers`
  (the virtio transport is written from scratch in `port/src/virtio.rs`), and no TPM/UEFI crate
  (ACPI/MB2/DMAR parsing is hand-written in `x86_64/src/platform/q35/`). smoltcp's `async` feature
  is enabled solely to un-gate its socket-waker plumbing (`async = []`, zero dependencies).

**Kernel crate graph (dependency direction is lint-enforced, rule R4 in `xtask/src/lintcontract.rs`):**
| Crate | Role | Depends on |
|---|---|---|
| `port` | arch-neutral Plan 9 semantics: `namec.rs`, `pgrp.rs`, `dev*.rs`, `devip/`, `virtio.rs`, `paqfs.rs`, `mcslock.rs`, `allocator.rs` | `crypto`, `ds` (+ the crates.io deps below) |
| `crypto` | SHA-256/HMAC/HKDF, ChaCha20 page sealing, BLAKE3 MAC, key hierarchy (`kdf.rs`, `key.rs`, `mac.rs`, `page.rs`, `session.rs`); crate-wide `#![forbid(unsafe_code)]` | crates.io only |
| `ds` | data structures: `roaring.rs`, `setops.rs`, `slab.rs`, `clientset.rs`, `tpht/` (the one place in `ds` allowed to hold `unsafe`, with `setops_simd.rs`) | none |
| `x86_64` | q35 platform: `platform/q35/{acpi,lapic,ioapic,pci,mb2,dmar,timer,rtc,churngate,netgate}.rs`, `exec.rs`, `trap.rs`, `syscall.rs`, `smp.rs`, `fpu.rs`, `pagealloc.rs`, `directmap.rs` | `port` |
| `aarch64` | platform tree `platform/{virt,raspi3b,raspi4b}/`, GICv2/v3 (`platform/virt/gic/`), `exec.rs`, `trap.rs`, `syscall.rs`, `vm.rs`, `pre_mmu/` | `port` |
| `riscv64` | vestigial: `l.S`, `sbi.rs`, `uart16550.rs` | `port`, `sbi-rt` |
| `xtask` | host task runner + lib (`config`, `image`, `harvey`, `gate`, `pcap`, `uregcheck`, `lintcontract`, `miri`, `test9p`, `std_build`, `std_overlay`, `symbolize`, `rforkh`) | `clap`, `serde`, `toml`, `target-lexicon` |

**Build/Dev — the xtask pattern:**
- `cargo xtask <cmd>` (alias in `.cargo/config.toml`). Subcommands (`xtask/src/main.rs`):
  `build`, `expand`, `kasm`, `dist`, `test`, `clippy`, `check`, `qemu`, `boot-test`, `ureg-check`,
  `rfork-header`, `miri`, `test-9p`, `initrd`, `image`, `gate`, `clean`, `std`.
- Config selection: `--arch <x86-64|aarch64|riscv64>` + `--config <name>` → loads
  `<arch>/lib/config_<name>.toml` (`load_config`); the TOML's `[config] platform/dev/ip/link/nodev/nouart`
  keys are emitted as `--cfg platform="…"`/`--cfg dev_<x>`/… through `--config build.rustflags='…'`
  (`xtask/src/config.rs:apply_platform_config`, `apply_rustflags`). Flags ride `build.rustflags`, never
  the `RUSTFLAGS` env var (which would replace the cfg set wholesale).
- Machine profiles (x86_64, all `-M q35 -accel kvm -cpu host -smp 2 -m 1024M`, `[dist] format = "elf"`):
  `q35` (dev `[]`), `q35lowmcfg`, `q35exec` (`exec`), `q35net` (`ether`), `q35shell` (`exec,bootchain,ether,ip`),
  `q35churn` (`exec,churn`), `q35churnshell` (`exec,bootchain,ether,ip,churn,cap` — the config
  `packages.kernel-x64` builds), `q35cpu` (`exec,bootchain,cap,ether,ip`, `[dist] append = "init=/amd64/init -c"`),
  `q35auth` (`exec,cap`), plus the build-only `config_default.toml`. aarch64: `virt`, `virtshell`
  (what `packages.kernel-virt` builds), `virtcpu` (`kernel-virt-cpu`), `virtexec`, `virtexec3`, `virtmulti`,
  `virtnotes`, `virtnet`, `virtip`, `virtchurn`, `virtpanic`, `virtlowecam`, `raspi4b`, `config_default` (raspi3b).
- The golden-invariant gate: `cargo xtask gate [--full] [--accel kvm|tcg]` (`xtask/src/gate.rs`).

**Testing (no external test framework):**
- Rust's built-in `#[test]`/`#[cfg(test)]`, run through `cargo xtask test` (`xtask/src/main.rs:TestStep`):
  first the static checks (`xtask::rforkh::check`, `xtask::lintcontract::check`), then cargo legs for
  `port`, `crypto`+`ds`, `crypto --doc`, a scalar-crypto leg (`--cfg chacha20_backend="soft"`, `sha2_backend="soft"`),
  `xtask` itself, the host arch crate (`--bins`, plus a virtshell-cfg leg on aarch64), and the
  9P2000.aead wire pins (`xtask::test9p::run`).
- `cargo xtask check` (`CheckStep`) cross-checks `crypto`+`ds` against both `lib/*-none-elf.json`
  specs with `-Z build-std=core,alloc` (the proof the pinned crates build FP-free).
- Miri: `cargo xtask miri [--seeds N]` over `ds/src/tpht` using a second toolchain derivation
  (`R9_MIRI_TOOLCHAIN`, `flake.nix` `toolchainMiri`) — `miri` is deliberately NOT in `rust-toolchain.toml`
  (lint rule R5).
- Boot gates: expect drivers in `gates/` + wrapper apps in `nix/gates/` (see INTEGRATIONS.md).

**IDE:** `.vscode/settings.json` wires rust-analyzer to `cargo xtask check --json`;
`.vscode/launch.json` has a CodeLLDB `gdb-remote localhost:1234` config for the aarch64 kernel
(pair with `cargo xtask qemu --arch aarch64 --gdb`).

## Key Dependencies

**Critical (crates.io, versions are the exact `Cargo.lock` locks):**

`port/Cargo.toml`:
- `smoltcp` 0.14.0 — TCP/UDP/ICMP/IPv4/IPv6/ARP/ND engines behind `/net` (`port/src/devip/`). Features:
  `medium-ethernet`, `medium-ip`, `proto-ipv4`, `proto-ipv6`, `proto-ipv4-fragmentation`,
  `proto-ipv6-fragmentation`, `socket-tcp`, `socket-udp`, `socket-icmp`, `socket-tcp-reno`, `alloc`,
  `multicast`, `auto-icmp-echo-reply`, `async`. Deliberately off: `socket-dhcpv4`, `socket-tcp-cubic`,
  `proto-ipv6-slaac`, segmentation offload.
- `miniz_oxide` 0.9.1 (`default-features = false`, `with-alloc`) + `adler2` 2.0.1 — raw RFC 1951 inflate
  for paqfs `DeflateEnc` blocks (`port/src/paqfs.rs`).
- `bitflags` 2.9.4.

`crypto/Cargo.toml` (all exact-pinned with `=`, all `default-features = false`):
- `sha2` =0.11.1, `hmac` =0.13.0, `hkdf` =0.13.0 — KDF substrate.
- `chacha20` =0.10.2 (`cipher`) — page sealing.
- `blake3` =1.8.7 (`pure`, `no_sse2`, `no_sse41`, `no_avx2`, `no_avx512`, `no_neon`) — the one MAC.
- `zeroize` =1.9.2 — key material.

`x86_64/Cargo.toml`: `x86` 0.52.0, `bitstruct` 0.1.1, `seq-macro` 0.3.6, `zerocopy` 0.8.27 (`derive`),
`bit_field` 0.10.3, `static_assertions` 1.1.0.
`aarch64/Cargo.toml`: `aarch64-cpu` 11.2.0, `bitstruct` 0.1.1, `num_enum` 0.7.4 (no default features).
`riscv64/Cargo.toml`: `sbi-rt` 0.0.3.
`ds/Cargo.toml`: `roaring` =0.11.5 as a `[dev-dependencies]`-only differential-test oracle (never in a kernel build).
`xtask/Cargo.toml`: `clap` 4.5.48 (`derive`), `serde` 1.0.225 (`derive`), `toml` 0.9.7, `target-lexicon` 0.13.3.

**Dependency rules (lint-enforced or documented convention — follow when adding a crate):**
- Only `port` may depend on `crypto`/`ds`; the arch crates reach them through `port` (R4).
- `default-features = false` on every kernel-side crate to stay `no_std`; no `std`/`oid`/`alloc`
  features on the crypto crates.
- Every new kernel dependency carries a provenance comment recording the compile probe on the
  pinned nightly for BOTH the host and the relevant `lib/<arch>-unknown-none-elf.json`, with a
  reference to the phase research's "Package Legitimacy Audit" (the shape in `crypto/Cargo.toml`).
  `crypto/` uses exact `=` pins; `port/` uses caret ranges.
- `Cargo.lock` is the supply-chain record: the Nix sandbox vendors from it (`importCargoLock`, plus
  the toolchain `rust-src` `library/Cargo.lock`) and never touches the network.
- New `--cfg` names derived from TOML (`dev_*`, `ip_*`, `link_*`, `nodev_*`, `nouart_*`, `platform`)
  MUST be predeclared in `[workspace.lints.rust] unexpected_cfgs.check-cfg` in `Cargo.toml` BEFORE the
  first code use; the TOML emission and the first `#[cfg]` land in the same commit.

**Infrastructure (host, via nixpkgs in `flake.nix`):**
- Toolchain: `rust-bin.fromRustupToolchainFile ./rust-toolchain.toml` (rust-overlay) — the single
  source of truth; pins are never restated in `flake.nix`.
- `llvm-objcopy` — from the toolchain's `llvm-tools` component (`OBJCOPY` env, `xtask/src/main.rs:objcopy`).
- `qemu`, `dtc` (`fdtput`) — all systems. Linux-only devshell additions: `grub2` (grub-mkrescue),
  `xorriso`, `expect`, `xorgserver` (Xvfb), `xdotool`, `procps`, `iproute2`, Harvey's `drawterm`.
- ISO builder runtime: `grub2`, a patched `grub2_efi` (`nix/grub2-efi-leave-module-pages-alone.patch`),
  `mtools`, `xorriso`, `binutils`, `gnused`, `gawk`; `pkgs.OVMF.fd` for the EFI gate leg.
- Harvey tree build: `plan9port` (`9c`, `9l`, `mk`, `rc`, …), `proot`, `bison`, `flex`, `ed`, `binutils`.
- Gate helpers: `expect`, `iproute2`, `iptables`, `procps` (net-doctor); `git` and the GNU text tools ride every gate app's `runtimeInputs`.

**Lint contract (`Cargo.toml` + `xtask/src/lintcontract.rs`):**
- `[workspace.lints.clippy] undocumented_unsafe_blocks = "deny"` — every `unsafe` block/fn/impl carries a
  SAFETY comment. Opted in (`[lints] workspace = true`) by `aarch64`, `x86_64`, `port`, `crypto`, `ds`;
  `riscv64` stays opted out (it carries its own `[lints.rust]` check-cfg for `platform = "nezha" | "virt"`).
- `rustfmt.toml`: `edition = "2024"`, `use_small_heuristics = "Max"`, `newline_style = "Unix"`.
- Static rules R1–R7 (`xtask/src/lintcontract.rs`): no Funnel Hashing under `ds/src`; `crypto/src` holds no
  `unsafe` token; `ds/src` forbids `unsafe` outside `tpht/` and `setops_simd.rs`; dependency edges (R4);
  no `miri` in `rust-toolchain.toml` and no soft-backend cfg in `.cargo/config.toml` (R5); lint opt-ins and
  `roaring` placement (R6); `BoxedStore` named only in its own module (R7). These run before any cargo leg
  in `cargo xtask test`.

## Configuration

**Environment:**
- No `.env` files; no secrets in-tree. Configuration is env vars + committed TOML/JSON data + Nix.
- xtask-read variables (`xtask/src/*.rs`): `CARGO`, `RUSTC`, `OBJCOPY`, `QEMU`, `TARGET` (override the
  target triple), `RUSTUP_TOOLCHAIN`/`RUSTUP_HOME` (objcopy discovery), `NIX_BUILD_TOP` (enables
  `--remap-path-prefix` for reproducible kernel bytes), `R9_ACCEL`/`R9_CPU` (QEMU overrides; precedence
  CLI flag > env > TOML > built-in default — never a silent KVM→TCG downgrade), `R9_MKPAQFS`,
  `R9_AUTHDOMAIN_GEN`, `R9_HARVEY_DIR` / `R9_HARVEY_DIR_ARM64` / `R9_HARVEY_DIR_AMD64` /
  `R9_HARVEY_TREE_SYSTEM` / `HARVEY_SRC` (the Harvey tree resolver, `xtask/src/harvey.rs`),
  `R9_HARVEY_REFERENCE_AMD64`/`_ARM64`, `R9_MIRI_TOOLCHAIN`, `R9_BOOT_TEST_TIMEOUT`,
  `R9_BOOT_TEST_FIRST_MARKER_TIMEOUT`, `R9_NET_SWEEP_MODE`, `R9_NETIP_SWEEP`, `R9_NETIP_SOAK_ROUNDS`.
- Devshell exports (`flake.nix` `devShells.default.shellHook`), each guarded so a user value wins:
  `R9_HARVEY_TREE_SYSTEM`, `R9_HARVEY_DIR_ARM64`, `R9_HARVEY_DIR_AMD64`, `R9_HARVEY_REFERENCE_AMD64`,
  `R9_HARVEY_REFERENCE_ARM64` (all lazy — entering the shell builds nothing), `R9_MKPAQFS`,
  `R9_MIRI_TOOLCHAIN` (eager), `R9_AUTHDOMAIN_GEN` (Linux only), `OBJCOPY`.
- Gate app contract (`nix/gates/*.sh` headers; the flake apps export the supply paths): `R9_ROOT`,
  `R9_KERNEL_X64_PKG`, `R9_KERNEL_PKG`, `R9_ISO_BUILDER`, `R9_NETDEV_EMITTER`, `R9_HARVEY_DIR_AMD64`/`_ARM64`,
  `R9_MKPAQFS`, `R9_AUTHDOMAIN_GEN`, `R9_NET_DOCTOR`, `HOST_ECHO_X64`, `HARVEY_NETADDR_SEAM`, `DRAWTERM_BIN`,
  `R9_GATE_OUT`, `R9_ACCEL`, `R9_CPU`, `R9_SMP`, `R9_MEM`, `R9_MEM_PATH`, `R9_NET` (`slirp|tap|vmnet`),
  `R9_SYSTEM` (`terminal|cpu`), `R9_QEMU`, `R9_ISO_APPEND`, `R9_QEMU_ARGV`, `R9_UEFI`, `R9_REQUIRE`,
  `R9_LARGEMEM_LOAD`, `R9_MEM_SIZES`, `R9_RUN_TAG`, `KERNDATE`, `GATE_MODE`. Bootargs tokens patched through
  the DTB/`--append` (`nicbar=`, `palloc_high_first=`, `heapselftest=1`, `aeadloop=1`, `palloc_max_frames`).
- Reproducibility pins inside `r9-iso-builder`: `SOURCE_DATE_EPOCH` (default 1735689600), `R9_ISO_DATE`
  (2025010100000000), `R9_ISO_VOLID` (`R9BOOT`); kernel staged `objcopy --strip-all` with store-hash
  zero-zap so the ISO never references a store path.

**Build config files:**
- `Cargo.toml` (workspace, lints, profiles, check-cfg), `Cargo.lock`, `rust-toolchain.toml`,
  `rustfmt.toml`, `.cargo/config.toml`.
- `lib/{x86_64,aarch64,riscv64}-unknown-none-elf.json` — kernel target specs (named by `[build] target`
  in every `<arch>/lib/config_*.toml`).
- `flake.nix`, `flake.lock`, `nix/harvey/*.nix`, `nix/gates/*.sh`, `nix/grub2-efi-leave-module-pages-alone.patch`.
- `x86_64/lib/grub.cfg` — the loader-config TEMPLATE (`@R9-MODULE@`, `@R9-APPEND@` tokens) every ISO
  builder emits from (xtask `emit_grub_cfg` and the flake `r9-iso-builder`).
- `xtask/manifests/{amd64,arm64}/*.toml` — image manifests (schema 1) for `cargo xtask image`.
- `.github/workflows/{gates,xtask}.yml` — CI.

## Platform Requirements

**Development:**
- Linux x86_64 is the primary venue (the x86_64 kernel, the ISO chain, and every x64 gate are
  `x86_64-linux`-only flake attributes). `/dev/kvm` writable for the KVM-native gates (the quick gate's
  required witness); TCG is an explicit `--accel tcg` / `R9_ACCEL=tcg` fallback.
- Linux aarch64 runs the aarch64 gates natively; aarch64-darwin needs a registered Linux remote builder
  for the Harvey trees (`docs/harvey-supply.md` §2 — lima `ssh-ng://r9-lima-builder`).
- Either rustup (toolchain per `rust-toolchain.toml`) or `nix develop` (which additionally provides QEMU,
  GRUB, xorriso, expect, dtc, the Harvey supply and `R9_MIRI_TOOLCHAIN`).
- Tap venue (`R9_NET=tap`): bridge `br0`, setuid `/run/wrappers/bin/qemu-bridge-helper`, ACL
  `/etc/qemu/bridge.conf` — host-owned; `nix run .#net-doctor` is the read-only preflight.
- Without Nix, `cargo xtask boot-test`/`ureg-check`/`initrd`/`image` need a Harvey tree named by
  `R9_HARVEY_DIR[_ARM64|_AMD64]` (no built-in default path — D-01).
- Parallel x86_64 gates on one host collide on the slirp hostfwd ports 127.0.0.1:17010 and :5670 — run
  them sequentially.

**Production (deployment = a bootable artifact):**
- x86_64: a GRUB2 El Torito ISO (`-cdrom`, SeaBIOS → GRUB → Multiboot2 → kernel; optional `--efi`
  entry for OVMF), `packages.boot-iso` / `packages.iso-builder` / `lib.bootIso`. Never `-kernel`.
- aarch64: the cargo-built ELF as `-kernel` plus a committed DTB (`packages.kernel-virt` ships
  `kernel-virt.elf` + `aarch64/lib/virt-gicv{2,3}.dtb`); the initrd is placed by QEMU's generic loader
  with `/chosen` patched via `fdtput`. Raspberry Pi netboot uses the gzipped flat image
  (`target/aarch64-unknown-none-elf/<profile>/aarch64-qemu.gz` as `kernel8.img`).
- Not self-hosting; there is no packaging/release pipeline beyond the Nix store outputs (`result`
  symlink, gitignored).

---

## Update 2026-12-21 — launch base, desktop and GPU stack

- **Nix launch layer:** `nix/launch/{image,venue,plan,vm}.nix`, `r9-vm.sh` and
  `prelude.expect`; `r9Image` builds Fossil root disks with `pkg-publish`,
  `mkfossil --verify` and optional host-realized `gen-0001`; multi-guest
  orchestration/L2 transports, paqfs install initrd/two-stage boots and
  data-disk/rootInPlace/audio options (LB-4 Steps 4/5/7); `gates/nix/*.nix`
  declare gates as configurations; `flake.nix` exposes `r9-vm`, `r9Image`,
  61 `boot-r9-*` attrs (38 on `r9-vm`, 23 legacy scripts), `gfx05-a64` and
  `checks.venus-oracle`.
- **Desktop and graphics userland:** `sys/src/lib/r9-venus` (Venus protocol
  writer, ringless client, transport), `sys/src/libstd_r9/examples/gfx05`
  (Vulkan/Venus triangle), `sys/src/lib/r9-desktop-config` + `rio` desktop
  configuration/startup, and the pure-Rust examples (`rio`, `acme`, `sam`,
  `guitools`, `games`, `factotum`, `r9-rebuild`, `netmgr`, …).
  `nix/modules/r9/desktop-apps.nix` and `nix/modules/r9-node-options.nix`
  project the options; `docs/r9-nix-options-reference.md` reads **395** leaves
  at this tree (regenerated with `R9_UPDATE_OPTION_DOCS=1`; pinned by
  `r9-nixcfg` and `tools/nixcfg-parity` options tests).
- **Kernels:** `x86_64/lib/config_q35desktop.toml` and
  `kernel-q35-desktop-release` (T5); `aarch64/lib/config_virtdesktop.toml` and
  `kernel-virt-desktop-release`; `aarch64/lib/config_virtcpu.toml` now carries
  `sd` for `boot-r9-cpu` (kernel `a786eaee`/`28eb7dc7`). `gfx05-a64` runs on
  release `virtdesktop` after `68a39824` heap-allocates the readback image
  (`kernel-virt-desktop-debug` remains available for debug).
- **QEMU:** stock devshell QEMU 11.1.2 for x86_64 KVM/GL
  (`virtio-gpu-gl-pci,blob=true,venus=true,hostmem=256M`, `egl-headless` or
  GTK GL under Xvfb); `nix/qemu-virgl.nix` packages QEMU 11.1.2 with
  virglrenderer 1.3.0 + MoltenVK and Cocoa GL on Darwin
  (`nix/qemu-virgl-{cocoa-gl-listener,darwin-no-map-fixed}.patch`,
  `nix/virglrenderer-macos-venus-inprocess.patch`).
- **Records/options:** `docs/r9-desktop-convergence-plan.md`,
  `docs/r9-x64-gate-venues.md`, `docs/r9-nix-options-reference.md` (395 leaves;
  regeneration command in `14-02-SUMMARY.md`).

---

*Stack analysis: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
