# Stage-0 self-hosting: packaging and verification guide

This is the concrete `SELF-01`/`SELF-02` recipe for a native
`rustc`/`rust-lld` on r9, plus the check that every locally verifiable
prerequisite is already true.  It does not claim `rustc` runs on r9 yet:
that needs the upstream host-triple plumbing listed at the end (`SELF-01`,
`SELF-06`).

The runnable check is:

```sh
nix develop -c sh tools/r9-toolchain/scripts/check_selfhost_readiness.sh
```

It writes only under `target/gates/selfhost-readiness/` and the existing
`target/` build trees.  Exit 0 means every local prerequisite passed; the
upstream checklist is printed as the remaining work.

## What is already pinned

| Piece | Where | What it proves |
| --- | --- | --- |
| `x86_64-unknown-r9` / `aarch64-unknown-r9` target specs | `tools/r9-toolchain/specs/` | rustc accepts the specs; `os = "r9"`, 64-bit little-endian, static, `panic = abort`, `rust-lld`/`gnu-lld`, no TLS |
| Static ELF64 contract | `port/src/elf.rs`, `tools/r9-toolchain/crates/r9-elfcheck` | `ET_EXEC`, ≤16 LOADs, one permission per load, 4 KiB congruence, no interp/dynamic/TLS, entry in an executable load, below the exact `USTOP` |
| `rust-lld` direct link | check script, `sys/src/libstd_r9/ld/` | `rust-lld -flavor gnu` produces a passing static ELF64 for both architectures |
| `libstd_r9` crate | `sys/src/libstd_r9`, `cargo xtask std` | a real `std` program (`rhello`) cross-builds and passes `r9-elfcheck` for both targets |
| APEX C/C++ link | `vendor/apex`, check script | Clang/Clang++ + `ld.lld` + `vendor/apex/libapex.a` produces passing static ELF64 smokes, zero undefined symbols, zero APEX/classic-APE mixing |
| Live C/C++ execution | `gates/apex/apex-smoke-a64.sh` | both APEX smokes run from `rc` on live r9 and exit 0 |

## Stage-0 recipe

### 1. Freeze the host ABI and target specs

The native toolchain is built **for** `aarch64-unknown-r9` (or
`x86_64-unknown-r9`) **with** a cross compiler.  The two specs are the
same ABI the cross-build uses today; the native build must not acquire a
host default:

* `os = "r9"` (not `none`) so `libstd_r9`'s PAL is selected.
* `llvm-target = *-unknown-none[-elf]` (LLVM's `none` ABI) while rustc's
  `os` stays `r9`.
* `relocation-model = "static"`, `panic-strategy = "abort"`,
  `has-thread-local = false`, `disable-redzone = true`.
* `linker = "rust-lld"`, `linker-flavor = "gnu-lld"`,
  `pre-link-args = ["-nostdlib"]`,
  `post-link-args = ["-zmax-page-size=4096", "-znoexecstack"]`.
* The link script stays beside the spec
  (`sys/src/libstd_r9/ld/<arch>-r9-user.ld`) and is installed into the
  native sysroot; the JSON cannot carry `-T`.

Validate a spec without building anything:

```sh
rustc --print cfg --target tools/r9-toolchain/specs/aarch64-unknown-r9.json
rustc -Z unstable-options --print target-spec-json \
  --target tools/r9-toolchain/specs/aarch64-unknown-r9.json
```

Required cfg lines include `target_os="r9"`, `target_arch="aarch64"`,
`target_pointer_width="64"`, `target_endian="little"`,
`target_feature="crt-static"`.

### 2. Teach LLVM the r9 triple

LLVM has no `r9` OS.  The stage-0 patch is deliberately small:

1. Add `r9` to `llvm/lib/TargetParser/Triple.cpp`'s OS parsing and
   `isOSBinFormatELF` mapping; canonicalize `*-unknown-r9` to an ELF
   object with the `none` environment (the same shape as
   `*-unknown-none`).
2. Keep AArch64/X86 codegen unchanged.  r9 is a normal 4 KiB-page ELF64
   target; `-z max-page-size=4096` is supplied by the spec, and no
   dynamic loader, TLS or exception tables are emitted.
3. Build `llvm-tblgen`/`llvm-config` for the host, then the r9
   cross-target libraries with the stage-0 Clang.  `rust-lld` itself is
   target-agnostic ELF code; the same LLD sources serve both host and
   target.

Verification:

```sh
rust-lld -flavor gnu --version
clang --target=aarch64-unknown-none-elf -c tiny.s -o tiny.o
rust-lld -flavor gnu -m aarch64elf -static -no-pie \
  -z max-page-size=4096 -z noexecstack \
  -T sys/src/libstd_r9/ld/aarch64-r9-user.ld -o tiny.elf tiny.o
r9-elfcheck --deny-warnings tiny.elf
```

### 3. Register the r9 host triples in rustc

A target is not a host.  Upstream rustc must be told that
`aarch64-unknown-r9` and `x86_64-unknown-r9` can *run* the compiler:

1. Add the target modules under
   `compiler/rustc_target/src/spec/targets/` (or the current layout) and
   list them in `rustc_target::spec::builtin_targets`.
2. Add the host triples to `src/bootstrap`'s host/target tables, the
   `Host` enum, `build_helper`, and the stage0 download/selection logic.
3. Make the compiler's own build scripts use the r9 sysroot and the
   freestanding C/C++ driver (below), not the host `cc`.
4. Keep `std`/`panic_abort`/`compiler_builtins`/`alloc`/`core` built for
   r9 from `rust-src` plus the `sys/src/libstd_r9/overlay/files` PAL.
   `-Zbuild-std-features=compiler-builtins-mem` remains required.
5. Install `rust-src`, the two target JSONs and the two linker scripts
   into the native sysroot's `lib/rustlib/<triple>/`.

The compiler build itself is then:

```sh
./configure --host=aarch64-unknown-r9 --target=aarch64-unknown-r9 \
  --enable-extended --tools=cargo,rustfmt,clippy \
  --set=target.aarch64-unknown-r9.cc=clang \
  --set=target.aarch64-unknown-r9.cxx=clang++ \
  --set=target.aarch64-unknown-r9.linker=rust-lld \
  --set=target.aarch64-unknown-r9.llvm-target=aarch64-unknown-none \
  --set=target.aarch64-unknown-r9.crt-static=true
```

`cc`/`cxx` here are the Clang driver with `vendor/apex/libapex.a` on the
link line (or a small wrapper that adds the APEX include/link flags).  The
Rust side uses `libstd_r9`; the C/C++ side uses APEX.  They are never
linked into one binary (`IG-D06`).

### 4. Build and install `rust-lld`

`rust-lld` is built from the same LLVM tree as the compiler.  For stage 0
it is enough to build the `lld` ELF driver for the r9 host and install it
as `lib/rustlib/<triple>/bin/rust-lld` in the native sysroot.  The target
specs already name it; no `cc` driver is involved.

### 5. Build `cargo`

Cargo is a normal Rust program.  Build it for the r9 host with the
stage-0 compiler and the same `libstd_r9` PAL.  The native cargo then
drives `rustc` exactly as the cross `cargo xtask std` does today, except
that `--target` may be omitted and the sysroot is local.

### 6. Native proof (SELF-01 / SELF-02)

On r9, in the native devshell:

```sh
rustc --print cfg --target aarch64-unknown-r9
cargo new hello && cd hello
cargo build --target aarch64-unknown-r9
r9-elfcheck --deny-warnings target/aarch64-unknown-r9/debug/hello
./target/aarch64-unknown-r9/debug/hello        # runs under the r9 kernel
```

The same binary must boot through the existing static ELF64 loader
(`STD-K06`) with no interpreter, no dynamic section and no TLS.  The
APEX live gate (`gates/apex/apex-smoke-a64.sh`) is the C/C++ sibling
proof; `r9-elfcheck` is the shared acceptance check.

## Remaining upstream plumbing (exact checklist)

| # | Item | Why it is still needed |
| --- | --- | --- |
| 1 | `*-unknown-r9` in rustc's **host** tables, not only target tables | `rustc` cannot be built or run for a host rustc does not know |
| 2 | LLVM `Triple` r9 OS parsing + ELF mapping | LLVM must accept the triple and emit r9's ELF64 |
| 3 | `rustc_codegen_llvm` + `rustc_llvm` built against r9's freestanding C/C++ ABI | the compiler links LLVM and needs a C/C++ runtime; APEX is that runtime |
| 4 | compiler-rt / builtins for the r9 host | no host libc; APEX supplies libc, compiler-rt must be built for r9 |
| 5 | `cargo`, `rustfmt`, `clippy` host builds | the native developer workflow |
| 6 | `rust-src` + the r9 overlay + linker scripts in the native sysroot | `-Zbuild-std` and `-T` must resolve without the checkout |
| 7 | native `rhello` + `r9-elfcheck` + boot on r9 | `SELF-01`/`SELF-02` acceptance |
| 8 | native kernel/userland rebuild on r9 | the `SELF-06` gate |

Items 1–6 are upstream LLVM/rustc plumbing; 7–8 are the phase gates.  The
local check script proves everything that can be proven before those
upstream changes land, and keeps the target/link/ABI facts pinned so the
stage-0 patch cannot drift.
