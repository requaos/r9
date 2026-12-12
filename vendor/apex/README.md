# Vendored APEX for r9

This directory is a provenance-pinned copy of
[`Harvey-OS/apex`](https://github.com/Harvey-OS/apex), the ANSI/POSIX
environment for Harvey built around musl libc, with the small r9 seam
needed to build it for `x86_64-unknown-none-elf` and
`aarch64-unknown-none-elf` with Clang and `ld.lld`.  It is the C runtime
for Phase 15 (`SELF-03`), and it is deliberately isolated from r9's
kernel crates, the root flake, and classic Harvey APE.

## Provenance

| Item | Value |
| --- | --- |
| Upstream | `https://github.com/Harvey-OS/apex` |
| Pinned commit | `69a3a102f2b8cb21fee3271b49c6ed25fb901f02` (`master`, 2019-10-11) |
| Pin date | 2026-12-11 |
| Vendoring method | `git archive`/`tar` of the upstream work tree at the pinned SHA, excluding `.git` |
| Upstream file count | 964 files (before the local additions below) |
| Licenses | `LICENSE` (Plan 9/Lucent terms, retained verbatim) and `LICENSE.mit` (musl's MIT terms, retained verbatim) |

APEX is commonly described as MIT-licensed because its musl-derived
portion is MIT (`LICENSE.mit`).  The Plan 9-derived files retain the
Lucent Public License / GPL terms in `LICENSE`; that file is kept
unchanged.  Nothing in this directory relicenses either portion.

The syscall table input is also pinned:

| Item | Value |
| --- | --- |
| Upstream | `https://github.com/requaos/harvey` |
| Pinned commit | `c697666ba315f137ca2fd11768f835d04bd9f018` (r9's root `flake.lock`) |
| File | `sys/src/libc/9syscall/sys.h` |
| Local copy | `sys/harvey_sys.h` (byte-for-byte, SHA-256 `1bdee4f1bbf3471b28dfc934b5c0cc898902d7f17cc9fe4e28d0aa47a0aecec8`) |
| Pin date | 2026-12-11 |

## What is local, and what is not

No upstream source file was edited except the two bookkeeping files
named below.  All r9-specific behavior is additive: new headers, new
assembly, new runtime files, a new generator, and build/test scripts.
Every added or renamed path is enumerated here — there are zero silent
forks.

### Additions

* `README.md` — this provenance statement.  Upstream's README is kept
  as `README.upstream.md` (the only rename).
* `Makefile` — standalone Clang/`ld.lld` cross-build for
  `libapex.a` and `tests/hello.c` on both targets.
* `flake.nix`, `flake.lock` — standalone devshell pinning
  `pkgs.clang`, `pkgs.llvmPackages.clang-unwrapped`, `pkgs.lld`,
  `pkgs.llvm` and `pkgs.gnumake` at r9's nixpkgs revision.
* `sys/harvey_sys.h` — the pinned Harvey `sys.h` input described above.
* `sys/r9_sys.h` — generated syscall numbers, r9 flags, and prototypes.
* `arch/x86_64/syscall_stubs.S` — generated r9 x86_64 stubs.
* `arch/aarch64/syscall_stubs.S` — generated r9 aarch64 stubs.
* `arch/aarch64/include/stdarg.h` — arm64 `va_list` builtins.
* `arch/aarch64/include/float.h` — arm64 IEEE constants and the
  `IEEE_8087` selection the dtoa code needs.
* `arch/aarch64/include/atomic.h` — arm64 atomic builtins.
* `arch/aarch64/include/ureg.h` — a compile shim; the real note frame is
  r9's `TrapFrame`, not libc's.
* `ld/x86_64-r9-user.ld`, `ld/aarch64-r9-user.ld` — the r9 one-load-per-
  permission layout (modeled on `sys/src/libstd_r9/ld/`).
* `runtime/crt0_x86_64.S`, `runtime/crt0_aarch64.S` — process entry for
  r9's kernel-provided argc/argv/envp stack.
* `runtime/apex_r9_runtime.c` — the r9 seam APEX expects from a host
  libc: fd table, errno, `sbrk` over `brk_`, four-argument `segattach`,
  three-argument `seek`, `writev`, and the plain memory/string
  primitives.  No `mmap` path exists here.
* `tools/gen_syscalls/` — the zero-dependency, `#![forbid(unsafe_code)]`
  Rust generator (`--check` included) and its tests.
* `tests/hello.c` — the static ELF64 C smoke program.
* `tests/check_elf.sh` — the `llvm-readelf` contract check (ELF64
  little-endian ET_EXEC, at most sixteen LOADs, one permission per
  LOAD, page alignment, no interpreter/dynamic section, nothing at or
  above USTOP).
* `tests/verify.sh` — one-command verification.
* `.gitignore` — ignores `/build/` and the generator's `target/`
  (the only edited upstream file, besides the README rename).

### Deliberately not compiled

The Makefile compiles the portable C set under `src/ap/` and excludes
the Plan 9 compiler's architecture trees (`386`, `amd64`, `arm`, `mips`,
`power`, `sparc`), `src/ap/crt/*`, and four host-facility files whose
roles the r9 seam supplies:

* `src/ap/bsd/ioctl.c` — `runtime/apex_r9_runtime.c` returns `ENOTTY`
  for the only probe APEX makes.
* `src/ap/gen/abort.c` — the local `abort` exits through `_exits`
  instead of dragging in the Plan 9 `kill` path.
* `src/ap/plan9/_envsetup.c`, `_fdinfo.c`, `_exit.c` — the local fd
  table, errno and exit seam replace them.  APEX's `_envsetup` reads
  `#e` and `/proc`, which this Phase 15 smoke does not require.

Excluded source files are untouched on disk.  The resulting
`libapex.a` contains every portable APEX object plus the generated
stubs, CRT and r9 seam.  Because the smoke uses `puts(3)` rather than
`printf(3)`, the archive's dtoa/vfprintf members are present but are not
pulled into the link; on aarch64 their `long double` paths would need a
`compiler-rt` builtins library that the minimal devshell does not ship.

## Syscall stubs

`tools/gen_syscalls` parses Harvey's `sys.h` and emits the header and
both stub files deterministically.  The wire form is r9's, not
Harvey's:

* x86_64: the number goes in `%rbp`; the return-address slot is at
  `[rsp]` and arguments at `[rsp+8]` upward; the trap is `syscall`;
  the result returns in `%rax`.  The push sequence mirrors
  `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs`'s `sysN`
  wrappers.
* aarch64: the number goes in `x0`; the reserved LR slot is at `[sp]`
  and arguments at `[sp+8]` upward; the trap is `svc #0`; the result
  returns in `x0`.

`SEEK` is r9's four-argument form (the new offset is written through
`rv`), and `SEGATTACH` is r9's five-argument form
(`attr, class, va, len, fd`, with a full 64-bit `len` and `fd == -1` for
anonymous classes).  `R9_RFNOLEGACY` (`1 << 18`) and `R9_RFSTACK`
(`1 << 19`) are r9 additions beyond Harvey's table.  The generated
wrappers are named `r9_bind`, `r9_seek` and `r9_segattach`: `bind(2)`
would collide with APEX's BSD socket `bind`, and the other two are r9's
wider wire forms.  APEX's older three- and four-argument spellings are
provided by `runtime/apex_r9_runtime.c`.

Check for drift with:

```sh
cargo run --manifest-path tools/gen_syscalls/Cargo.toml -- --check
```

or from r9's root:

```sh
nix develop -c cargo run --manifest-path vendor/apex/tools/gen_syscalls/Cargo.toml -- --check
```

The generator resolves `sys.h` from `--sys-h`, then
`$R9_HARVEY_DIR_AMD64`/`$R9_HARVEY_DIR_ARM64`, then the pinned
`sys/harvey_sys.h`.  The devshell exports point at r9's built Harvey
trees, which do not carry sources, so the pinned copy is the normal
standalone input.

## Building

From `vendor/apex`:

```sh
nix develop
make check
```

or directly:

```sh
nix develop ./vendor/apex -c make -C vendor/apex check
```

The outputs are `build/x86_64/libapex.a`, `build/x86_64/hello.elf`,
`build/aarch64/libapex.a` and `build/aarch64/hello.elf`.  `make check`
runs `tests/check_elf.sh` on both ELFs.  Builds are freestanding,
static, and use `ld.lld` with the r9 linker scripts; no host libc is
linked.

## Invariants

* APEX never calls `mmap`.  The heap is `brk_`/`sbrk`; large objects use
  r9's `segattach`/`segdetach`/`segfree` with the five-argument ABI.
* APEX objects are never linked into the same binary as classic Harvey
  APE objects.  The two C runtimes stay segregated (`IG-D06`).
* This directory does not edit or depend on r9's kernel crates, the root
  `flake.nix`, `Cargo.toml`, `port/`, `x86_64/`, `aarch64/`,
  `sys/src/libstd_r9/`, or `xtask/`.
