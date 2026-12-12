# r9

[Plan 9](https://plan9.io/plan9/) in Rust.

<p align="center">
  <img src="docs/img/plan-r.svg" alt="A TOP SECRET dispatch sheet bearing a large boxed letter R: Plan R authenticated, proceed with r9" width="560">
</p>

r9 is a reimplementation of the Plan 9 kernel and native Rust userland derived from Plan 9 and Harvey. It boots a full Plan 9 environment (`init` → `paqfs` → `rc` → `cpu` / `drawterm` → `rio`) on QEMU `q35` (`x86_64`) and `virt` (`aarch64`), and runs ordinary Rust programs compiled against an in-tree `std` overlay (`libstd_r9`) directly over Plan 9 system calls.

---

## What Is Built

### Kernel & SMP (`port/`, `x86_64/`, `aarch64/`)
- **Dual-architecture `-smp 2` bring-up:** QEMU `q35` (`x86_64`, APIC/TSC-deadline 1 ms tick, XSAVE/AVX + FXSAVE fallback) and QEMU `virt` (`aarch64`, PSCI `CPU_ON`, GICv2/GICv3 DTB dispatch, EL0 generic counter, HVF & TCG).
- **Concurrency & scheduling:** Fine-grained ranked locks (`IrqSpinLock`, `LockRank`, debug watchdog), per-CPU work-stealing `RunQueues`, eager and zero-IPI epoch TLB shootdowns, kernel worker processes (`kproc`), and full process-table exit reaping (`STD-K01`).
- **Memory management & reclaim:** Demand-loaded user text/data, Roaring page pools (`clean`/`dirty`/`pinned`) with AVX2 & NEON SIMD set kernels, Flattened-TPHT clock-sweep page cache (`palloc.hash`), `segattach`/`segdetach`/`segfree` lazily shared segments (`STD-K03`), `RFSTACK` (`1 << 19`) for scoped threads, compressed-RAM anonymous swap (`LZ4` + `CRC32C`, `#c/swap`), and 2 MiB block allocation/promotion.
- **Executable formats:** Native static **ELF64** loader (`port/src/image.rs`, `SegKind::Rodata`, W^X and malformed-ELF refusals by name, `cargo xtask symbolize`) alongside Plan 9 `a.out` for Harvey binaries (`STD-K06`).
- **Kernel devices:** `#c` (console, `#c/bintime` with `port/src/tod.rs` writes, `#c/sysstat`, `#c/sysname`, `#c/swap`, `#c/urandom`, `#c/pid`), `#d`, `#e`, `#s` (`/srv`), `#|`, `#p` (`/proc` including `waitstop`), `#¤` (`devcap` `caphash`/`capuse`), `#S` (`devsd` over modern `virtio-blk` with persistence and >4 GiB BAR/DMA support), `#l` (`virtio-net`), `#I` (`devip` dual-stack IPv4/IPv6 TCP & UDP with `headers` mode), and `#M` (`devmnt` + boot-gated `aeadloop=1` `9P2000.aead` loopback server).
- **Safety boundary:** Per-module `#[forbid(unsafe_code)]` across `port/` (four named floor modules) and `ds/` (two named unsafe modules), crate-level `#![forbid(unsafe_code)]` on `crypto/`, workspace `clippy::undocumented_unsafe_blocks = "deny"` on all five kernel crates, mechanically tracked in `UNSAFE-AUDIT.md`.

### Cryptographic & Data-Structure Foundations (`crypto/`, `ds/`)
- **`crypto/` (`#![forbid(unsafe_code)]`):** RFC 8439 ChaCha20, Keyed BLAKE3, HKDF-SHA256, `KeyCapability` hierarchy, and `9P2000.aead` session/transcript key derivation & re-keying.
- **`ds/`:** Hand-written Roaring bitmaps with AVX2/NEON SIMD kernels (`setops_simd.rs`), Flattened & Chained TPHT (verified under Miri), lock-free Boehm seqlock generational `Slab` (`FidTable`), `SuperpageResidency`, and inline-to-Roaring `ClientSet`.
- **`9P2000.aead` wire baseline:** All base + extension opcodes encoded/decoded/pinned (`port/tests/aead_*.rs`), sharded seqlock-slab `FidTable`, and in-kernel loopback stress gate.

### Native Standard Library (`sys/src/libstd_r9/`) & Rust Userland
- **`libstd_r9` (Phase 9 complete on `x86_64` & `aarch64`):** Upstream Rust `std` + 29-file Plan 9 syscall overlay (5 floors, 2 signature dirs, 19 `#![forbid(unsafe_code)]` backends, 0 undocumented sites) + 33 counted anchor edits. Supports `std::fs`, `std::net` (IPv4/IPv6 TCP & UDP), `std::thread` & `std::thread::scope`, `std::sync` (over `rendezvous`), `std::process`, `std::env`, `std::io::pipe`, `std::time` (`RDTSC`/`CNTVCT_EL0` + `#c/bintime`), `std::alloc` (`dlmalloc` + `>= 2 MiB` `segattach` arena), `std::os::fd`, and `std::os::r9` (`bind`, `mount`, `unmount`, `rfork_self`, `post_service`, `fork`, `wait`).
- **Std test suites:** `stdsuite` (137 passed, 0 failed, 15 ignored) plus 28 upstream `library/std/tests` binaries — **29/29 held** on both `x86_64` (KVM & TCG) and `aarch64` (HVF & TCG) (`sys/src/libstd_r9/upstream/RESULTS.md`).
- **Userland libraries & daemons:** `r9-9p` (`#![forbid(unsafe_code)]` 9P2000 codec + `Handler` server, oracle-pinned against Harvey C), `r9-cmdlib`, `wc`, and Rust `factotum` (`#![forbid(unsafe_code)]` core replacing Harvey's `/amd64/bin/hfactotum` live across `cpu`/`auth`/`services`/`tier`, and staged on `aarch64` `bootfs`).

> Right now, r9 is not self-hosting; see `HowItWorks.md` and `sys/src/libstd_r9/README.md` for architecture internals.

---

## Quick Start

Enter the pinned Nix devshell (provides the pinned Rust nightly, `llvm-tools`, QEMU 11.1.2, and lazy Harvey artifact paths):

```sh
nix develop
```

Build kernels or ordinary Rust `std` binaries:

```sh
# Build kernels
cargo xtask build --arch x86-64 --config q35cpu
cargo xtask build --arch aarch64 --config virtshell

# Build a native ELF64 Rust std program (x86-64 or aarch64)
cargo xtask std --arch x86-64 --program rhello
cargo xtask std --arch aarch64 --program rhello

# Run host unit tests (1,855+ tests across port, ds, crypto, xtask, aarch64, user cores)
cargo xtask test

# Run std and suite gates in QEMU (-smp 2)
nix run .#boot-r9-std-x64
nix run .#boot-r9-std-suite-x64
nix run .#boot-r9-std-a64
nix run .#boot-r9-std-suite-a64
```

---

## `cargo xtask` Command Matrix

Run `cargo xtask help` or `cargo xtask <cmd> --help` for full option details.

### Build & Inspection

| Command | Key Flags | Purpose |
|---|---|---|
| `build` | `--arch <x86-64\|aarch64\|riscv64>`, `--config <name>`, `--debug\|--release`, `--verbose` | Build the r9 kernel for an architecture and profile (`aarch64/lib/config_*.toml`, `x86_64/lib/config_*.toml`). |
| `dist` | `--arch`, `--config`, `--debug\|--release`, `--verbose` | Build a multibootable / bootable kernel image (runs `llvm-objcopy` / platform packaging). |
| `check` | `--json`, `--verbose` | Run `cargo check` across workspace crates and kernel targets. |
| `clippy` | `--arch`, `--config`, `--debug\|--release`, `--verbose` | Run `clippy` with workspace lints (`undocumented_unsafe_blocks = deny`). |
| `expand` | `--arch`, `--debug\|--release`, `--verbose` | Expand Rust macros for the selected kernel crate. |
| `kasm` | `--arch`, `--debug\|--release`, `--verbose` | Emit kernel assembly for the selected architecture. |
| `clean` | — | Run `cargo clean`. |
| `symbolize` | `<elf> <pc>...` | Demangle fault addresses (`pc=0x…`) from an r9 program's `.symtab` (symbols, no DWARF). |

### Host Verification & Contracts

| Command | Key Flags | Purpose |
|---|---|---|
| `test` | `--debug\|--release`, `--json`, `--verbose` | Run the full host test suite (`port`, `ds`, `crypto`, `xtask` incl. `overlay_lints` & `threat_model`, `aarch64`, `test-9p`, and `test-user`). |
| `test-9p` | — | Run `crypto::session` and `port/tests/aead_*.rs` `9P2000.aead` wire/transport/FidTable pins. |
| `test-user` | — | Run host unit tests for pure Rust userland cores (`cmdlib`, `rhello`, `wc`, `r9-9p`, `factotum`). |
| `miri` | `--seeds <N>` (default `64`) | Run Miri over `ds/src/tpht` using `$R9_MIRI_TOOLCHAIN` with `-Zmiri-many-seeds=0..N`. |
| `ureg-check` | — | Verify Harvey's `arm64/include/ureg.h` and `amd64/include/ureg.h` match r9's pinned trap-frame layouts. |
| `rfork-header` | `--check` | Generate `sys/include/rfork.h` from `port/src/rfork.rs` (or fail with `--check` if stale). |

### QEMU, Images & Gates

| Command | Key Flags | Purpose |
|---|---|---|
| `qemu` | `--arch`, `--config`, `--gdb`, `--kvm`, `--accel <tcg\|kvm\|hvf>`, `--cpu <model>`, `--dump_dtb <file>`, `--debug\|--release`, `--verbose` | Build (`build` + `dist`) and boot r9 interactively under QEMU. |
| `boot-test` | `--arch`, `--config`, `--accel`, `--cpu`, `--debug\|--release`, `--verbose` | Boot r9 on a serial socket and assert ordered boot markers (`virt`, `virtpanic`, `virtexec`, `virtmulti`, `virtnotes`, `q35*`). |
| `gate` | `--arch`, `--full`, `--force-no-rio`, `--serial-check <cmd=marker>`, `--accel <kvm\|tcg>`, `--verbose` | Run the golden-invariant gate (`image:cpu` + `q35cpu` → `drawterm` → `rio` + `-G` control check); `--full` runs the full gate suite. |
| `initrd` | `--arch`, `--config`, `--verbose` | Assemble `target/bootfs.paq` from `xtask/manifests/arm64/smoke.toml`. |
| `image` | `--arch`, `--image <name>`, `--compare-reference`, `--emit-manifest <path>`, `--libraries`, `--verbose` | Assemble a paqfs image from `xtask/manifests/<objtype>/<image>.toml` with two-way drift and Rust provenance checks. |

### `libstd_r9` & Upstream Std Suite

| Command | Key Flags | Purpose |
|---|---|---|
| `std` | `--arch`, `--program <name>` (default `rhello`), `--test <package>`, `--verbose` | Apply the r9 overlay to `rust-src`, build `std` via `-Zbuild-std` with lint caps lifted, and emit `target/std/<arch>/<program>.elf`. |
| `std-upstream-manifest` | — | Regenerate `xtask/manifests/{amd64,arm64}/suite.toml` from `chain.toml`/`bootfs.toml` and upstream `library/std/tests`. |
| `suite-args` | `--arch` | Print the suite gate's binary list, arguments, timeouts, and pinned pass/fail/ignore counts. |
| `suite-check` | `<CAPTURE>`, `--arch` | Judge a suite gate console capture against `xtask::std_upstream::PINS` (29/29 binaries). |
| `std-upstream-report` | `<CAPTURE>` | Update the results table in `sys/src/libstd_r9/upstream/RESULTS.md` from a suite capture. |

### Selected Nix Gate Apps (`flake.nix`)

- **aarch64 (`virt`, `-smp 2`):** `boot-r9-smoke`, `boot-r9-tier1`, `boot-r9-net-smoke`, `boot-r9-cpu`, `boot-r9-smp-stress`, `boot-r9-mem-pressure`, `boot-r9-swap`, `boot-r9-sd`, `boot-r9-std-a64`, `boot-r9-std-suite-a64`.
- **x86_64 (`q35`, `-smp 2`):** `boot-r9-x64`, `boot-r9-smoke-x64`, `boot-r9-tier1-x64`, `boot-r9-auth-x64`, `boot-r9-services-x64`, `boot-r9-churn-x64`, `boot-r9-net-smoke-x64` (`-high-bar`, `-high-frames`, `-iommu`, `-uefi`, `-heap-growth`, `-soak`), `boot-r9-smp-stress-x64`, `boot-r9-mem-pressure-x64`, `boot-r9-swap-x64`, `boot-r9-sd-x64`, `boot-r9-sd-high-frames-x64`, `boot-r9-large-memory-x64`, `boot-r9-std-x64`, `boot-r9-std-suite-x64`.

---

## Roadmap

### v3.0 — Cross-Build Harness & Wire Foundations
- [x] **Phase 1 (Stage P0):** Cross-build harness, manifest-driven image builder, golden-invariant gate (`cargo xtask gate`)
- [x] **Phase 2 (Guide Phase 0):** Design lock, threat model, and unified `port::rfork` flag reservation
- [x] **Phase 3 (Guide Phase 1):** `crypto/` (ChaCha20, Keyed BLAKE3, HKDF) and `ds/` (Roaring, Flattened/Chained TPHT, `ClientSet`)
- [x] **Phase 4 (Guide Phase 2):** `9P2000.aead` wire codec, TLV parser, session transport, re-keying, and `FidTable`

### v3.1 — Early SMP & Cluster Fabric
- [x] **Phase 5 (Guide Phase 3):** Course correction (seqlock-slab `FidTable`, `RFNOLEGACY = 1<<18`, `x86_64` deny lint), `-smp 2` on `aarch64` & `x86_64`, demand paging, Roaring page pools, TPHT page cache, AVX2/NEON SIMD set kernels, and 2-CPU `aeadloop` stress gate
- [ ] **Phase 6 (Guide Phase 4):** Distributed `9P2000.aead` mesh & service discovery
  - [x] `06-01`: Rust `factotum` on `libstd_r9` (`x86_64` live; `aarch64` staged, `USER-05` pending aarch64 `p9sk1` cap fix)
  - [ ] Multi-lane wire (Header MAC, `FrameFlags`, `MeshRouteHeader`, 36B `StatelessCap`, `AFID_REKEY`/`FID_CURRENT`)
  - [ ] `Noise_IKpsk2`, Ed25519 `MeshCert`, Roaring CRLs (`revoked.roar`), and `domctl` CLI
  - [ ] `exportfs`, TCP/mesh `devmnt`, legacy bounce gateway (`RFNOLEGACY`), and two-VM `virtio-net` gate
  - [ ] Prefix-atomic `Tcompound`, bidirectional `Tstream`, per-client fenced `LeaseRecord`/`Tlease_revoke`, `Treclaim`, `MNT_MESH_SOFT` parallel union mounts, and `#M` ring bypass
  - [ ] Signed 208B `MeshBeaconV1` discovery (`cmd/beacon`, `cmd/discover`, 30s/330s multi-path lifecycle)
  - [ ] `BulkPage` zero-copy sealed-frame demand pager (`ds/src/aead_pager.rs`, `{x86_64,aarch64}/src/aead_fault.rs`)
- [ ] **Phase 7 (Guide Phase 5):** Stack-safe note delivery and `riscv64` SMP/`port::rfork` sync

### v3.2 — Memory Reclaim, Native `std` & SMP Scale-Out
- [x] **Phase 17:** Clock-sweep page cache, `kproc` pager, zero-IPI epoch compressed-RAM anonymous swap (`#c/swap`), and 2 MiB block class
- [x] **Phase 9 (Milestone STD):** Native `libstd_r9` overlay, native static ELF64 loader (`STD-K06`), `std::os::fd`/`std::os::r9`, `r9-9p`, and `stdsuite` + 28 upstream std tests on both `x86_64` and `aarch64`
- [ ] **Phase 8:** >2-CPU SMP scale-out (8-way soak), full arm64 HVF series, WINDOWS ledger closures, and `#c/sysstat` load/idle/irq accounting

### v3.3 — Harvey Userland Port (Track P)
- [ ] **Phase 10 (Stage P1):** Kernel devices `#c #d #e #s #| #I #p` full Harvey parity in safe Rust
- [ ] **Phase 11 (Stage P2):** Base CLI (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`) in Rust, removed from fallback manifest
- [ ] **Phase 12 (Stage P3):** Complex userland (`sam`, `rio`, `upas`, remaining userland/libraries; `6c`/`6a`/`6l` and classic APE retained as bootstrap binaries)

### v3.4 — Storage & Graphics
- [ ] **Phase 13 (Guide Phase 6):** Storage engine & 12-node cluster permission suites
  - [x] `13-01`: Modern `virtio-blk` + `#S` (`devsd`) with persistence gates and >4 GiB BAR/DMA support
  - [x] `13-02`–`13-08`: Host-tested `venti/` (BLAKE3 scores, Chained-TPHT index, 64-byte tags, structured-zstd, GC/TRIM) and `fossil/` (file tree, directories, Son/Father snapshots) crates; `ventitest`'s four `#S` legs staged in the chain image with `THIRD_PARTY_LICENSES.md`
  - [ ] `13-09`: The live 300 TiB gate (`boot-r9-venti-scale-x64`) and the records — driver and flake app built as a manual harness; by the owner's D-35 there is no CI job and no 300 TiB or 1 TiB run in CI (the owner has no hardware that backs a 300 TiB image; CI stays fast and cheap). STOR-09/11/12's live legs remain unrun, and the permission suites remain; STOR-13's engine/UEFI half and STOR-10's kernel-heap half are deferred
- [ ] **Phase 14 (Guide Phase 7):** Native `devdraw`, VirtIO-GPU Venus (`#G`), host VRAM blit, and hardware-rendered triangle in `rio`

### v4.0 — Self-Hosting & Harvey Retirement
- [ ] **Phase 15 (Guide Phase 8):** Native `rustc`, `rust-lld` (ELF64 directly), vendored APEX + Clang, r9 builds r9
- [ ] **Phase 16 (Final):** Deprecation checklist with Harvey absent, archive Harvey read-only

### Parallel Tracks (Can Run Concurrently With Core Kernel Phases)
- [ ] **Track M — Mobile Terminal (`r9term` Android) & Mesh Enrollment** *(unblocked now by Phase 6 Wave 1 `crypto/` + wire)*: `tools/r9term/` Android app (`wgpu` `/dev/draw`, touch-to-3-button chords, `r9cpu` reverse-mount, Camera2 QR onboarding), delegated `MeshCert::verify_chain`, `domctl invite` QR, `enrollsrv`, and `cpusrv` (`docs/r9term-*.md`, `docs/cert-verify-chain-design.md`, `docs/domctl-qr-invite-design.md`, `docs/enrollsrv-claim-responder-design.md`, `docs/cpusrv-r9cpu-daemon-design.md`)
- [ ] **Track R — Sovereign RBAC / Stacked ACLs & `roads` Federation** *(r9-rbac, domctl rbac, r9-roads verifier and roadssrv wire/PoP/CRL/single-operator core landed 2026-12-11; FROST/9P/exportfs next; Fossil hooks in Phase 13)*: `R9RBAC01` stacked role inheritance & lossless `rnix`/`rowan` CST mutator in `domctl rbac`, plus `roads` federated identity fabric and `roadssrv` RFC 9591 FROST co-signed arbitrator (`docs/r9-rbac-stacked-acl-spec.md`, `docs/r9-domctl-rbac-design.md`, `docs/r9-roads-federated-identity-spec.md`, `docs/r9-roadssrv-daemon-design.md`)

---

## Runtime Dependencies & Environment Contract

- **Nix (recommended):** `nix develop` supplies the pinned nightly Rust toolchain, `llvm-tools`, QEMU 11.1.2, and lazy `R9_HARVEY_DIR_ARM64` / `R9_HARVEY_DIR_AMD64` / `R9_MKPAQFS` exports.
- **Outside Nix:** `cargo xtask dist` / `qemu` requires `llvm-objcopy` (`rustup component add llvm-tools`, or set `OBJCOPY=$(which llvm-objcopy)`) and `qemu-system-x86_64` / `qemu-system-aarch64` on `PATH`.
- **Harvey tree contract:** `boot-test`, `ureg-check`, `initrd`, and `image` resolve Harvey via `R9_HARVEY_DIR` (override), `R9_HARVEY_DIR_ARM64` / `R9_HARVEY_DIR_AMD64`, or `HARVEY_SRC` — there is no implicit `../harvey` default.
- **Nix packages:** `nix build .#kernel-virt` builds the sandboxed `aarch64` `virtshell` ELF and commits both `virt-gicv2.dtb` and `virt-gicv3.dtb` (GIC driver dispatched dynamically on DTB compatible string).

---

## Running on QEMU

| Arch | Platform / Profile | Command |
|---|---|---|
| `aarch64` | `raspi3b` | `cargo xtask qemu --arch aarch64 --verbose` |
| `aarch64` | `raspi4b` | `cargo xtask qemu --arch aarch64 --config raspi4b --verbose` |
| `aarch64` | `virt` (interactive) | `cargo xtask qemu --arch aarch64 --config virt` |
| `aarch64` | `virt` boot-tests (`virt`, `virtpanic`, `virtexec`, `virtmulti`, `virtnotes`) | `cargo xtask boot-test --arch aarch64 --config <profile>` |
| `aarch64` | `virtshell` (`bootfs` → `/bin/rc`) | `nix run .#boot-r9-smoke` |
| `x86-64` | `q35` (TCG / KVM) | `cargo xtask qemu --arch x86-64 [--kvm] --verbose` |
| `x86-64` | `q35cpu` (`drawterm` → `rio` gate) | `cargo xtask gate` |
| `riscv64` | `virt` | `cargo xtask qemu --arch riscv64 --verbose` |

---

## Running on Real Hardware™️

r9 has booted on:
- Raspberry Pi 4 (prints `r9` via miniuart).

### Raspberry Pi Netboot

With a TFTP server configured for your netboot directory:

```sh
cargo xtask dist --arch aarch64 --verbose && cp target/aarch64-unknown-none-elf/debug/aarch64-qemu.gz ../netboot/kernel8.img
```

In the Raspberry Pi firmware's `config.txt`:

```ini
enable_uart=1
core_freq_min=500
```
