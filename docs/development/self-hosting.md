# Self-hosting

> **Current status: native self-hosting is complete on aarch64, including r9 rebuilding and booting itself and the Stage-1/Stage-2 `rustc` bootstrap reproducibility gate.**
> **Evidence boundary:** x86_64 has native ELF and parity evidence, but some symmetric live q35 gates remain venue-pending. No physical self-hosting run is claimed.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Current implementation, the executed preparation-to-bootstrap dependency path, final gates, dependencies, and remaining venue work. Older preparation documents are historical where they disagree with this page.

The authoritative current ledger is [`.planning/REQUIREMENTS.md`](../../.planning/REQUIREMENTS.md#self-hosting-toolchain-guide-phase-8), whose native self-hosting requirements are all checked with commits and live gates. The committed scripts under [`gates/rustc`](../../gates/rustc/), [`gates/apex`](../../gates/apex/), and [`gates/selfhost`](../../gates/selfhost/) define what those claims actually execute.

## Current capability and evidence matrix

| Capability | Current implementation and aarch64 evidence | x86_64 boundary |
|---|---|---|
| **Native `rustc`** | `aarch64-unknown-r9` host support, whole-file metadata reads instead of `mmap`, statically linked `cg_clif`, and static pipe proc-macro servers. Live gates compile/link/run `rhello`, derive + attribute macros, and an `r9-build` workspace. Recorded commits include `3e36b392`, `c084e0fc`, `f3193699`, `a023b1c3`, and `ea93dbba`. | Native x86_64 compiler artifacts and ELF/parity gates exist (`48e3895b`, `91836568`). Do not infer that every live q35 leg has run; off-host scripts explicitly report `GATE-VENUE not-linux`. |
| **Native `rust-lld`** | Native `rust-lld` links a freestanding object into static ELF64 and executes the result twice in the live aarch64 gate (`2a8e45e3`). The kernel loads ELF64 directly; the old ELF-to-`a.out` conversion idea is retired. | x86_64 ELF parity and q35 gate implementations exist. Live q35 evidence is not uniformly established. |
| **APEX runtime** | `vendor/apex/` carries the MIT, musl-based runtime and generated syscall stubs (`36370f26`). The live APEX gate (`39b8adf1`) runs C and C++ static ELF64 programs on r9. | Host-side x86_64 APEX ELFs are checked by the gate family; this page does not claim a corresponding live q35 pass without a run record. |
| **Clang/LLVM and optimized Rust** | Native `clang`/`clang++`, static `libLLVM*.a`, and dual-backend `rustc_codegen_llvm` + `cg_clif` (`dcdeaea7`, `4fa01487`). Live C11/C++17 STL and LLVM `-O3` Rust gates are recorded 2× GREEN (`5c392841`, `e3ae1718`, `b0c6832b`). R9PKG01 `pkgs.clang` and `pkgs.rustc-llvm` indexes are verified. | Native x86_64 artifacts and parity gates exist; some live q35 venue runs remain pending. |
| **Carried Plan 9 C bootstrap** | Carried `6c`/`6a`/`6l` and `7c`/`7a`/`7l`, headers, `libc.a`, and classic APE build native Plan 9 C beside APEX (`600d6d0c`, `e96f4be2`). The live gate proves both runtimes in one session but never mixed into one binary. | Both architecture supply sets are carried. The cited live bootstrap-vs-APEX proof is aarch64; no broader live claim is needed for the carried bootstrap capability. |
| **r9 builds r9; `rustc` builds `rustc`** | On persistent Fossil+Venti, native r9 builds its kernel and `boot`, `init`, `rc`, `rio`, and `fossilsrv`; the self-compiled system boots to rio. `r9-builds-r9-a64` is 2× GREEN (`01035c23`, `2d9ca340`). Stage-1 builds Stage-2 `rustc`; that compiler builds `rhello` and the kernel, with the reproducibility assertion below (`2eb5ecfc`, 2× GREEN). | The symmetric scripts implement the q35 path and have 7/7 ELF checks plus explicit `GATE-VENUE not-linux` results in the ledger. **The final x86_64 live q35 self-hosting gates remain pending.** |

These are host and QEMU results, not physical-board results. A checked requirement means its stated acceptance evidence exists; it does not mean every architecture/venue combination is green.

### Superseded preparation status

`.planning/ROADMAP.md` still contains an older preparation summary saying only the APEX runtime and carried C bootstrap capabilities are complete. [`docs/selfhost-prep-roadmap.md`](../selfhost-prep-roadmap.md), [`tools/r9-toolchain/README.md`](../../tools/r9-toolchain/README.md), and [`tools/r9-toolchain/STAGE0-SELFHOST.md`](../../tools/r9-toolchain/STAGE0-SELFHOST.md) likewise describe preparation and formerly remaining upstream work. Those documents explain the design path, but their old status language is superseded by the current requirements ledger and committed live gates. The current root `README.md` is aligned with the completed aarch64 status and the x86_64 venue boundary.

## Harvey retirement is not self-hosting

Harvey retirement and native self-hosting answer different questions:

- **Retirement** removes the external Harvey flake input and checkout dependency. The remaining Plan 9 bootstrap supply is carried verbatim under [`sys/bootstrap/`](../../sys/bootstrap/README.md), and APEX lives under `vendor/apex/`.
- **Self-hosting** proves that r9 can execute the compilers and build drivers needed to compile r9 and `rustc` on r9 itself.

Keeping `6c`/`6a`/`6l`, their arm64 counterparts, and classic APE as compatibility/bootstrap binaries does not contradict retirement or self-hosting. They are not rewritten in Rust, and classic APE is never linked into an APEX binary. Conversely, deleting the external Harvey tree would not prove that native `rustc`, `rust-lld`, Clang, Cargo, or the final bootstrap gates work.

The external Harvey archive action also has a separate boundary: the in-repo banner and `vendor/harvey/` removal are complete, while archiving the upstream `requaos/harvey` GitHub repository read-only remains an owner action in the current requirements ledger.

## The executed preparation-to-bootstrap path

The stages below are the implemented dependency path from preparation through the final bootstrap, not a list of work still to start.

| Stage | Purpose and dependencies | Current outcome |
|---|---|---|
| **Compiler readiness** | Compiler-grade exec arguments, bare `/bin` resolution, large stacks/memory behavior, pure-Rust `r9-git`, native std/ELF64, APEX, and the storage/package foundations needed by large toolchains. | Prerequisites are implemented and exercised by the native tools and final gates. This stage is enabling work, not a separate self-hosting requirement. |
| **Native linker** | Build the C++17/compiler-rt floor over APEX, then cross-build native `rust-lld` for r9. Depends on compiler readiness/APEX and non-`mmap` LLVM support. | Complete; live aarch64 link-and-run proof. |
| **Fast native Rust compiler** | Register r9 host triples, avoid `mmap`, statically link `cg_clif`, and replace dynamic proc-macro loading with static pipe servers. Depends on the native linker and the rustc/std patch queue. | Complete; live compiler, proc-macro, and `r9-build` proofs. |
| **Full LLVM and Clang** | Build native Clang/Clang++, static LLVM archives, and `rustc_codegen_llvm` over APEX/libc++. Adds the optimized backend beside Cranelift. | Complete; live C/C++ and `-O3` Rust proofs. |
| **Native build drivers** | Build offline-first Cargo without libgit2/curl/OpenSSL/SQLite, use vendored sources, and provide the compact `r9-build` driver. Depends on the native compiler/linker and source/package supply. | Native Cargo builds a vendored multi-crate workspace twice; `r9-build` handles deterministic dependency order and proc-macro artifacts. |
| **True bootstrap gates** | Combine the native toolchain, r9 sources, R9PKG01/Venti, and a persistent Fossil root. First rebuild r9 and boot it; then rebuild `rustc` and check reproducibility. | Complete on aarch64 with both final gates 2× GREEN. x86_64 live q35 completion evidence remains venue-pending. |

The arrows below are dependency arrows, not claims that every stage ran on every architecture.

```mermaid
flowchart LR
  READY[Compiler readiness] --> LLD[Native rust-lld]
  READY --> LLVM[Clang and LLVM]
  LLD --> CLIF[rustc with cg_clif and pipe proc-macros]
  LLD --> LLVM
  CLIF --> BUILD[Offline Cargo and r9-build]
  LLVM --> BUILD
  CLIF --> BOOT[Final bootstrap gates]
  BUILD --> BOOT
  LLVM --> BOOT
  APEX[APEX runtime] --> LLD
  APEX --> LLVM
  STORE[Fossil, Venti, R9PKG01, r9-src] --> BOOT
  CBOOT[Carried C bootstrap] -. compatibility, not a Rust dependency .-> BOOT
```

The native linker supplies the linker used by both compiler paths. The Cranelift compiler stage proves the pure-Rust/Cranelift route before the LLVM stage adds optimization. Native build drivers make workspace builds practical. The final bootstrap gates are where those tools, the source closure, and persistent storage become operating-system and compiler bootstrap evidence. The carried C bootstrap remains compatibility evidence beside this path rather than a dependency of the Rust compiler.

## Native toolchain architecture

### `rust-lld` and static ELF64

The stage-0 LLD build uses the pinned LLVM tree, APEX, libc++/libc++abi, and compiler-rt. Its r9 support avoids `mmap`: file input uses read-based buffers and output falls back to memory. The resulting native linker emits static ELF64 accepted by `r9-elfcheck` and by the kernel's ELF loader. There is no dynamic interpreter, TLS, or ELF-to-`a.out` wrapper.

### `rustc` and `cg_clif`

The rustc patch queue registers `aarch64-unknown-r9` and `x86_64-unknown-r9` as host-capable targets, integrates the `libstd_r9` PAL, and makes `memmap2` consumers read whole files into vectors. The initial compiler statically links `rustc_codegen_cranelift`, avoiding an LLVM C++ dependency and `dlopen`. The later compiler carries both Cranelift and LLVM backends.

### Proc-macro pipes

A proc-macro crate builds as a static ELF64 `lib<crate>.r9pm` server plus an `.rmeta` sidecar. `rustc` spawns that server and exchanges length-prefixed frames over stdin/stdout `#|` pipes. It does not load a shared object. The [`r9-procmacro-srv`](../../tools/r9-toolchain/crates/r9-procmacro-srv/README.md) protocol caps frames at 1 MiB and supports version/list/expand/shutdown messages with checked lengths.

### LLVM and Clang

The compiler binaries that contain LLVM link APEX and the C++ runtime because LLVM is C++. This does **not** put APEX into every Rust program: ordinary Rust output still uses `libstd_r9`, `rust-lld`, and the Rust user linker script. Native Clang/Clang++ and static `libLLVM*.a` support both C/C++17 and `rustc_codegen_llvm`, including optimized `-O3` builds.

### Cargo and `r9-build`

Native Cargo is offline-first and contains no libcurl/OpenSSL, libgit2/gix, SQLite, C dependencies, `mmap`, or new syscalls. It consumes vendored source directories. Its r9 rustc-wrapper mode works around the compiler's cross-directory rlib rename limitation by collecting metadata/object output and writing the archive itself.

[`r9-build`](../../tools/r9-toolchain/crates/r9-build/README.md) is the compact, dependency-free alternative driver. It resolves workspaces/path/vendored dependencies and features, computes deterministic topological order, emits `rustc`/`rust-lld` commands, handles `.r9pm` + `.rmeta` proc-macro artifacts, and caches by content fingerprints. Build scripts and git dependencies fail closed rather than acquiring hidden host behavior.

```mermaid
flowchart LR
  SRC[r9 and Rust sources] --> DRIVER[Native Cargo or r9-build]
  VEND[Vendored crate closure] --> DRIVER
  PM[Static .r9pm server plus .rmeta] <-->|stdin/stdout pipes| RUSTC
  DRIVER --> RUSTC[Native rustc]
  CLIF[Static cg_clif backend] --> RUSTC
  LLVMA[libLLVM archives and Clang] --> RUSTC
  APEXRT[APEX and libc++ runtime] --> LLVMA
  RUSTC --> LLD[Native rust-lld]
  LLD --> ELF[Static ELF64]
  ELF --> CHECK[r9-elfcheck and execution]
  CHECK --> BOOT[Kernel and userland artifacts]
```

The diagram shows native compilation inside r9. APEX/libc++ supports the LLVM-containing compiler; it is not linked into ordinary Rust user binaries. Proc-macro execution is a separate process connected by pipes, not a dynamically loaded library.

## Final bootstrap and reproducibility gates

### Gate 1: `r9-builds-r9`

[`r9-builds-r9-a64.sh`](../../gates/selfhost/r9-builds-r9-a64.sh) publishes and verifies the signed R9PKG01 package index and Venti CAS, stages r9 sources and the native toolchain on a persistent Fossil+Venti image, then performs two boots:

1. **Baseline boot:** native `rustc-llvm`, Cargo, `r9-build`, and `rust-lld` compile the aarch64 kernel and the five core userland programs inside r9. The artifacts are written to `/selfhost-built`, snapshotted, and QEMU is killed outright.
2. **Self-compiled boot:** the host extracts and ELF-checks the persisted artifacts, installs the self-compiled userland, rebuilds the boot-fossil initrd from the self-compiled `boot` and `fossilsrv`, and boots the **self-compiled kernel** to rio. The gate requires exact SHA-1 identity for all five programs, `rio --version`, and a `rio --stdio` 9P version handshake.

The final marker is `R9-BUILDS-R9-PASS`. The requirements ledger records two consecutive GREEN runs.

### Gate 2: `rustc` builds `rustc`

[`rustc-bootstrap-a64.sh`](../../gates/selfhost/rustc-bootstrap-a64.sh) reuses the persistent self-hosting stage and pinned rust/LLVM source closures:

1. Stage-1 native `rustc` compiles and runs `rhello`, builds the real `rustc_graphviz` compiler crate, and builds Stage-2 `rustc` from `compiler/rustc` with the LLVM feature inside r9.
2. The host extracts the 326,988,944-byte Stage-2 ELF, validates it, and checks for both LLVM and Cranelift backend symbols.
3. A second boot runs Stage-2 from DEV_ROOT. Stage-2 compiles/runs `rhello` and builds the aarch64 kernel. The driver requires `RUSTC-BOOTSTRAP-PASS`, and the ledger records two consecutive GREEN runs.

**Reproducibility scope.** The ledger calls this Stage-1==Stage-2 reproducibility. The executable assertion is `R9-BOOTSTRAP-HELLO-REPRO-OK`: Stage-1 and Stage-2 must produce `rhello` binaries with identical SHA-1 hashes. The gate does **not** claim that the Stage-1 and Stage-2 compiler executables themselves are byte-identical. That distinction matters when describing the result.

```mermaid
sequenceDiagram
  participant H as Host stage-0 and evidence extraction
  participant S1 as r9 with Stage-1 native toolchain
  participant F as Persistent Fossil and Venti
  participant S2 as r9 with Stage-2 and self-built artifacts
  participant R as Self-compiled rio system
  H->>S1: Boot baseline kernel, sources, sysroot, and native tools
  S1->>S1: Build kernel and core userland, then build Stage-2 rustc
  S1->>F: Snapshot self-built artifacts and compiler
  H->>F: Extract persisted artifacts
  H->>H: r9-elfcheck and backend/identity checks
  H->>S2: Boot self-compiled kernel and Stage-2 toolchain
  S2->>R: Verify self-compiled userland and rio 9P handshake
  S2->>S2: Compile rhello and kernel with Stage-2
  S2->>S2: Require Stage-1/Stage-2 rhello SHA-1 equality
```

This summarizes two related gates, not one uninterrupted boot. Host work stages sources and verifies persisted outputs; the operating-system and compiler builds themselves execute natively inside r9. The rio leg belongs to `r9-builds-r9`, while the Stage-2 compiler and reproducibility legs belong to `rustc-bootstrap`.

## Running the gates

The small live gates are useful when changing a specific toolchain layer:

```sh
# APEX, native rust-lld, and carried C bootstrap
nix develop -c gates/apex/apex-smoke-a64.sh
nix develop -c gates/apex/lld-live-a64.sh
nix develop -c gates/apex/bootstrap-vs-apex-a64.sh

# Native rustc, proc-macros, LLVM, Cargo, and r9-build
nix develop -c gates/rustc/rustc-live-a64.sh
nix develop -c gates/rustc/rustc-procmacro-a64.sh
nix develop -c gates/rustc/rustc-llvm-live-a64.sh
nix develop -c gates/rustc/cargo-live-a64.sh
nix develop -c gates/rustc/r9-build-live-a64.sh

# Final aarch64 bootstrap gates, in dependency order
nix develop -c gates/selfhost/r9-builds-r9-a64.sh
nix develop -c gates/selfhost/rustc-bootstrap-a64.sh
```

These are not one-command fresh-checkout builds. They require the stage-0 native sysroots and binaries produced by the scripts in [`tools/r9-toolchain/scripts/`](../../tools/r9-toolchain/scripts/), plus vendored/pinned source caches for the bootstrap. The second final bootstrap gate consumes the first gate's persistent stage. Its default shape is a single vCPU, 16 GiB guest, and a 10,800-second expect timeout; plan venue time and disk accordingly.

The symmetric `*-x64.sh` scripts require an `x86_64-linux` host for live q35 execution. Off that host, several scripts intentionally perform their host ELF checks, print `GATE-VENUE not-linux`, and exit 0 before the live leg. That is **not** a live pass. A required x86_64 verification run must use the correct host and require the real pass marker.

The final bootstrap gates are not per-push jobs in the current GitHub workflows. Re-run them after relevant kernel, std, storage, package, or toolchain changes rather than assuming ordinary CI covers them.

## Remaining work and honest limits

- **x86_64 live venue evidence:** run the symmetric native compiler and final q35 bootstrap gates on `x86_64-linux`, retaining actual KVM/TCG identity and captures. Existing ELF/parity checks do not close this gap.
- **Ongoing regression evidence:** the recorded aarch64 gates prove the landed result, but the full bootstrap gates are expensive and not continuously run. Keep the requirements ledger and run artifacts current when the inputs change.
- **Physical self-hosting:** none is claimed here. A board run would need its own named hardware and evidence.
- **External Harvey archive:** archiving the upstream GitHub repository read-only is separate from the completed native bootstrap work.

For the host/QEMU/physical evidence model and CI rules, see [Testing and CI](testing-and-ci.md). For the host-side development and image supply used to reach these native gates, see [Development with Nix](nix.md).
