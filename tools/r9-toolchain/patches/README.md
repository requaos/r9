# Stage-0 upstream patch queue (`llvm/` + `rustc/`)

These are the version-pinned upstream patch templates required by
`tools/r9-toolchain/STAGE0-SELFHOST.md` for a native r9 `rust-lld` and
`rustc`.  They are templates until the pinned upstream trees are
checked out; every hunk was generated from the exact pinned file
content and applies cleanly with `git apply --check` / `patch --dry-run`
against a tree populated from those revisions (verified by the
authoring harness).

## Pinned revisions

| Queue | Upstream | Pinned revision | Identifies as |
| --- | --- | --- | --- |
| `llvm/0001-triple-r9.patch`, `llvm/0002-support-r9-no-mmap.patch` | `rust-lang/llvm-project` | `41256ab128f2af613b4a16771cda6baa36b55f45` | LLVM/LLD 22.1.0 (release line `llvmorg-22.1.0`), the tree carried by rustc 1.95.0-nightly |
| `rustc/0001-host-triples-r9.patch` | `rust-lang/rust` | `842bd5be253e17831e318fdbd9d01d716557cc75` | `rustc 1.95.0-nightly (842bd5be2 2026-01-29)` |

The pinned revisions match the toolchain that produced the readiness
evidence in this repository: `rustc 1.95.0-nightly`, LLVM 22.1.0, and
`rust-lld -flavor gnu` `LLD 22.1.0`.  The APEX devshell's host clang is
21.1.8 and is only the cross-compiler used for `vendor/apex`; it is not
the LLVM tree these templates patch.

## Apply order

Apply from the root of the matching checkout.  The LLVM tree is
normally the `llvm/` submodule/checkout (`R9_LLVM_SRC` for the build
script); patch `0002` depends on `R9` from `0001` and must be applied
after it.

```sh
# 1. LLVM Triple: OS r9, ELF default, none-environment canonicalization
git -C "$R9_LLVM_SRC" apply -p1 \
  "$PWD/tools/r9-toolchain/patches/llvm/0001-triple-r9.patch"

# 2. LLVM Support: non-mmap MemoryBuffer + r9 Support stubs
git -C "$R9_LLVM_SRC" apply -p1 \
  "$PWD/tools/r9-toolchain/patches/llvm/0002-support-r9-no-mmap.patch"

# 3. rustc: aarch64-unknown-r9 / x86_64-unknown-r9 host triples + memmap fallback
git -C "$R9_RUST_SRC" apply -p1 \
  "$PWD/tools/r9-toolchain/patches/rustc/0001-host-triples-r9.patch"
```

A non-git checkout works the same way with GNU `patch -p1 < ...`.
Check before applying with `git apply --check -v <patch>` or
`patch -p1 --dry-run < <patch>`.

### What each patch changes

* `llvm/0001-triple-r9.patch` — `Triple.h`/`Triple.cpp`:
  `OSType::R9` (`"r9"`), `parseOS` recognizes `r9`, `getDefaultFormat`
  returns `ELF` for R9, `isOSR9()` helper, and `normalize()` maps the
  freestanding `*-unknown-r9` / `*-unknown-r9-elf` spelling to the
  none-environment/ELF shape.  AArch64/X86 codegen tables are untouched;
  the target yields normal 4 KiB-page ELF64 and the specs supply
  `-z max-page-size=4096 -z noexecstack`.
* `llvm/0002-support-r9-no-mmap.patch` — `MemoryBuffer.cpp`,
  `Unix/Path.inc`, `Unix/Memory.inc`, `Unix/Unix.h`, `Unix/Signals.inc`,
  and the Support/LLD build shims needed for a real stage-0 build:
  `shouldUseMmap()` returns false on `__r9__`, `readNativeFileSlice()`
  uses `lseek` + `read` instead of the raw 4-argument r9 `pread` wire
  stub, `mapped_file_region` is a `function_not_supported` stub (LLD's
  `FileOutputBuffer` falls back to its in-memory buffer), and
  `Memory::allocateMappedMemory`/`releaseMappedMemory` use the existing
  APEX heap (`malloc`/`free`) for that fallback instead of mmap,
  `statvfs`/`statfs` are
  `ENOSYS`, `::stat` is called through `__stat_ap`/`lstat`, `<dlfcn.h>`
  and POSIX `siginfo_t`/`SA_SIGINFO` signal registration are disabled
  on r9 (Plan 9 notes instead).  Support/ABI shims cover
  `ExitCodes`, BLAKE3/xxhash NEON, CrashRecoveryContext (no signal
  handlers), Mustache/raw streams/raw sockets, TargetParser `Host` and
  the Mach-O driver's `mman` include.  For `-DR9_STAGE0=ON`, LLD builds
  ELF-only with LTO/CodeGen/Target libraries omitted (bitcode input is
  rejected with a clear error), `Memory.h`'s `thread_local` allocator is
  static on `__r9__` so no PT_TLS is emitted, the build uses
  `-DLLVM_ENABLE_PIC=OFF` so `-fPIC` does not override `-fno-pic` and
  emit GOT relocations discarded by APEX's linker script, and the driver
  template exports `extern "C" main` because APEX CRT enters C `main`
  directly.
  The C/POSIX primitives and libc++ external-threading header this
  relies on are in `vendor/apex`; see `LLVM-APEX-GAPS.md`.
* `rustc/0001-host-triples-r9.patch` — `rustc_target`:
  `Os::R9`, new `aarch64_unknown_r9.rs` / `x86_64_unknown_r9.rs`
  built-in targets (`llvm-target = *-unknown-none[-elf]`,
  `os = r9`, `rust-lld`/`gnu-lld`, static, `panic = abort`, no TLS,
  no red zone, 4096-page/noexec post-link args, `host_tools: true`);
  `build_helper::targets::target_supports_std` keeps r9 on the
  libstd_r9 overlay/std path; bootstrap adds `STAGE0_MISSING_TARGETS`
  entries, `clang`/`clang++` defaults in `cc_detect`, a
  `CMAKE_SYSTEM_NAME=Generic` branch for LLVM/LLD, and disables CI
  download for r9.  `rustc_data_structures::memmap` treats
  `target_os = "r9"` like wasm/miri (whole-file `read_to_end` for
  `Mmap`, `Vec` for `MmapMut`), covering rustc_metadata's metadata
  mapping.  In this rustc revision there is no standalone
  `src/bootstrap` `Host` enum: host triples are `TargetSelection`
  values derived from `BUILD_TRIPLE` / `CFG_COMPILER_HOST_TRIPLE`, so
  the host-table registration is the builtin target metadata
  (`host_tools`), `build_helper`, and the bootstrap sanity/cc/LLVM/
  download changes above.

## Build flags and APEX integration

Stage-0 `rust-lld` is built with `LLVM_ENABLE_THREADS=OFF`,
`-DR9_STAGE0=ON`, `-DLLVM_ENABLE_PIC=OFF`,
`-DHAVE_LIBPTHREAD=0 -DHAVE_LIBDL=0 -DHAVE_LIBRT=0`,
`LLVM_ENABLE_RTTI=OFF`, `LLVM_ENABLE_EH=OFF`, `LLVM_ENABLE_TERMINFO=OFF`,
`LLVM_ENABLE_ZLIB=OFF`, `LLVM_ENABLE_ZSTD=OFF`, `LLVM_ENABLE_LIBXML2=OFF`,
`LLVM_ENABLE_LIBEDIT=OFF`, `LLVM_ENABLE_CURSES=OFF`, and
`LLVM_TARGETS_TO_BUILD=AArch64;X86`.  With `R9_STAGE0=ON` the LLD-only
target links just `lldELF` plus Support/Object/MC/... and omits
CodeGen/Target/LTO libraries, so the ELF-only driver does not carry
either LLVM target backend or bitcode compiler.  `build_stage0_lld.sh`
adds `-Wl,--gc-sections` to the APEX link script and installs the
ELF-checkable binary (sections are kept so `r9-elfcheck` can verify the
symbol table); the resulting static aarch64 `rust-lld` is about 10.2 MiB,
under r9's 16 MiB mounted-binary exec staging ceiling, with no PT_TLS.
`R9_LLVM_TABLEGEN` must point at a host `llvm-tblgen` built from the
pinned `llvm-project` revision (the APEX devshell's 21.1.8 tblgen is
rejected by the 22.1.0 tablegen sources).

The C/C++ compiler is the APEX devshell `clang`/`clang++` with:

```
--target={aarch64-unknown-none-elf,x86_64-unknown-none-elf}
-std=gnu++17 -ffreestanding -fno-builtin -fno-stack-protector -fno-pic -fno-pie
-fno-ident -fno-asynchronous-unwind-tables -fno-unwind-tables
-fno-exceptions -fno-rtti -fno-threadsafe-statics -nostdinc -nostdinc++
-D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION
-D_REENTRANT_SOURCE -DPATH_MAX=4096 -D__r9__=1
-isystem vendor/apex/include -isystem vendor/apex/{amd64,arch/aarch64}/include
```

and links against `vendor/apex/build/<arch>/libapex.a` with the APEX
link script (`vendor/apex/ld/<arch>-r9-user.ld`).  The r9 C++17
sysroot is built by `build_stage0_cxx.sh` from the host's libc++/libc++
ABI/compiler-rt sources using `-DLIBCXX_ENABLE_THREADS=ON
-DLIBCXX_HAS_EXTERNAL_THREAD_API=ON -DLIBCXX_ENABLE_LOCALIZATION=ON
-DLIBCXX_ENABLE_RANDOM_DEVICE=ON` and `_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE`
(APEX's `<__external_threading>` keeps libc++ single-threaded; no
`pthread_create` or syscall is added).  `R9_CXX_INCLUDE` points at the
sysroot `include/c++/v1`; `R9_CXX_LIB` can point at `libc++.a` or its
directory, and the wrapper links sibling `libc++abi.a` and
`libclang_rt.builtins.a` inside the same `--start-group` as `libapex.a`
(see `vendor/apex/README.md` and the script headers).  APEX is never
linked into the Rust `std` binary side (`IG-D06`).

### Apply/verify steps without an LLVM checkout

```sh
# 1. Dry-run the driver: validates the queue, target spec, APEX ld script
#    and prints the exact cross-build commands.  No LLVM checkout needed.
sh tools/r9-toolchain/scripts/build_stage0_lld.sh --help
sh tools/r9-toolchain/scripts/build_stage0_lld.sh --dry-run

# 2. With a checkout + applied patches:
R9_LLVM_SRC=/path/to/llvm-project \
  sh tools/r9-toolchain/scripts/build_stage0_lld.sh --dry-run
R9_LLVM_SRC=/path/to/llvm-project \
  sh tools/r9-toolchain/scripts/build_stage0_lld.sh
# Optional: R9_STAGE0_ARCH=x86_64, R9_LLVM_TABLEGEN=/path/to/llvm-tblgen,
# R9_CXX_INCLUDE=..., R9_CXX_LIB=..., R9_STAGE0_BUILD_DIR=...,
# R9_INSTALL_DIR=/native/sysroot

# 3. Local readiness check (includes the dry-run and APEX floor checks):
nix develop -c sh tools/r9-toolchain/scripts/check_selfhost_readiness.sh

# 4. APEX live gate (if vendor/apex changed):
nix develop -c gates/apex/apex-smoke-a64.sh

# 5. Live native rust-lld gate (SELF-02):
nix develop -c gates/apex/lld-live-a64.sh
```

`build_stage0_lld.sh` exits 2 with a clear message when `R9_LLVM_SRC`
is unset for a real build; `--dry-run` still succeeds without it.
The build's output is installed as
`$R9_INSTALL_DIR/lib/rustlib/<triple>/bin/rust-lld` (default
`target/stage0-lld/sysroot/<triple>/bin/rust-lld`).  Since the freshly
linked ELF is a r9 binary it cannot run on the host; validate it with
`r9-elfcheck --deny-warnings` (and later boot it on r9).

## Remaining LLVM/rustc readiness checklist

After this queue and `vendor/apex` floor land, the remaining items on
`STAGE0-SELFHOST.md` are:

* [x] a r9 C++17 standard library (libc++ headers + libc++/libc++abi
      archives) built with APEX, wired via `R9_CXX_INCLUDE`/`R9_CXX_LIB`
      (`build_stage0_cxx.sh`, aarch64 and x86_64)
* [x] `llvm-tblgen` host build matched to the pinned `llvm-project`
      commit, then the r9 cross-target LLVM/LLD build
      (`build_stage0_lld.sh`; aarch64 `rust-lld` passes
      `r9-elfcheck --deny-warnings`)
* [x] P1B live proof for the native `rust-lld`:
      `gates/apex/lld-live-a64.sh` runs `/tmp/rust-lld` on live r9,
      links a freestanding object, and executes `/tmp/linked.elf` twice
      (stage-0 LLD is ELF-only; LLVM bitcode/LTO input is rejected)
* [ ] compiler-rt/builtins and `rustc_codegen_llvm`/`rustc_llvm`
      linked against r9's freestanding C/C++ ABI (APEX)
* [ ] `cargo`, `rustfmt`, `clippy` built for the r9 host against the
      `libstd_r9` PAL
* [ ] install `rust-src`, the two target JSONs and the two linker
      scripts into the native sysroot's `lib/rustlib/<triple>/`
* [ ] native `rustc` compiles/links a `libstd_r9` `rhello`
      (`SELF-01`), native `rust-lld` links it (`SELF-02`), and the
      image boots on r9
* [ ] `SELF-06`: native kernel/userland rebuild on r9
