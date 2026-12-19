# Stage P4 cargo patch queue (`patches/cargo/`)

Offline-first native **cargo** for `aarch64-unknown-r9` and
`x86_64-unknown-r9`, built with the r9 `libstd_r9` PAL and `rust-lld`.
The native binary is pure Rust: it has no libcurl/openssl, no
libgit2/gix, no sqlite, no C dependencies, no mmap and no new syscalls.
New modules and compat shims carry `#![forbid(unsafe_code)]`.

## Pinned base

| Piece | Pin | Notes |
| --- | --- | --- |
| Cargo source | `rust-lang/cargo@efcd9f58636c1990393d495159045d9c35e43b8f` | cargo 0.96.0, reports `cargo 1.95.0 (efcd9f586 2026-01-23)` |
| `url` | `=2.5.7` | vendored crates.io crate, patched by `deps/url-r9.patch` |
| `tar` | `=0.4.44` | vendored crates.io crate, patched by `deps/tar-r9.patch` |
| `jobserver` | `=0.1.34` | vendored crates.io crate, patched by `deps/jobserver-r9.patch` |

The exact version pins in the cargo workspace `Cargo.toml` keep the
vendored dependency patch context stable. `Cargo.lock` is part of the
patch queue and keeps the pinned registry packages on their upstream
versions.

## Queue

Apply to a pristine cargo source tree (cargo source checkout root) in
order, then vendor dependencies before building:

1. `0001-r9-offline-cargo.patch`
   - Drops `curl`/`curl-sys`/`openssl`, `git2`/`git2-curl`/`libgit2-sys`,
     `gix`, and `rusqlite` from the r9 dependency graph; they remain
     gated behind `#[cfg(not(target_os = "r9"))]`.
   - Adds pure-safe `r9-compat/` workspace crates for `getrandom` 0.2/0.3
     (`#c/urandom`), `filetime` (std file times), `curl`/`curl-sys`
     (offline error surface), and `is_executable` (r9 permission bits);
     switches `crates/home` to its local workspace copy; builds `blake3`
     with the pure Rust backend.
   - Adds `src/cargo/sources/registry/offline_r9.rs`, a placeholder remote
     registry so source replacement can validate a vendored directory
     source without network/git/curl; `global_cache_tracker_r9.rs` replaces
     the sqlite-backed tracker; `ops/cargo_package/vcs_r9.rs` and
     `sources/git/r9.rs` are offline stubs; `sources/path.rs` skips gix
     file walking.
   - Adds r9 `libstd_r9` PAL adjustments: manual `split(':')` path handling
     (`join_paths`, `dylib_path`, `resolve_executable`, plugin search),
     no-op env removal guards, `flock`/job setup/stdio/read2/shell/process
     shims, `umask` fallback, and no-op symlink paths.
   - Adds `src/bin/cargo/r9_rustc_wrapper.rs` (see below).

2. `deps/url-r9.patch` (url 2.5.7)
   - Adds `target_os = "r9"` arms to the `file://` URL path conversions
     using std path strings.

3. `deps/tar-r9.patch` (tar 0.4.44)
   - Adds r9 header path encoding, `fill_platform_from` using
     `std::os::r9::fs` metadata/permissions, symlink refusal, ownership
     no-op and permission application.

4. `deps/jobserver-r9.patch` (jobserver 0.1.34)
   - Adds a local-only in-process semaphore module (`src/r9.rs`) and gates
     the wasm fallback to `not(any(unix, windows, target_os = "r9"))`.
     `Client::configure` is a no-op on r9 (no inherited pipe fds).

The dependency patches are applied to the **vendored** crate directories
(not as path replacements) and the script refreshes each crate's
`.cargo-checksum.json` file hashes while preserving the upstream package
checksum. The vendored tree contains both cargo's workspace dependencies
and the overlaid `library/Cargo.lock` standard-library dependencies
(`rustc-demangle`, `compiler-builtins` support crates, etc.).

## r9 rustc rlib wrapper

The native r9 rustc compiler cannot rename archive members across
directories on Plan 9 (its rlib writer uses a tempdir member + `wstat`
rename), so it silently leaves only `.rmeta` output for `--emit=link`.
The cargo patch adds a rustc wrapper mode inside the cargo binary:

```sh
RUSTC_WRAPPER=/arm64/r9/cargo
R9_CARGO_RUSTC_WRAPPER=1
```

When cargo invokes the wrapper for a `--crate-type lib/rlib` emit with
`--emit=link`, the wrapper rewrites the emit to `metadata,obj=<tmp>` plus
`-C codegen-units=1` (unless specified), runs the real rustc, and writes a
standard ar archive containing `lib.rmeta` and `obj.o` itself using std
file I/O (no C, no mmap, no unsafe). Non-rlib invocations pass through
unchanged. The live gates set both variables in the guest rc script.

## Build

The build script stages the pinned tarball/source, applies the queue,
vendors dependencies under the gitignored
`target/stage0-cargo/vendor/`, applies the three dependency patches,
updates `.cargo-checksum.json`, builds with `-Zbuild-std` over the
overlaid rust library, installs `target/stage0-cargo/<arch>/bin/cargo`,
and runs `r9-elfcheck --deny-warnings`:

```sh
# aarch64
R9_STAGE0_RUSTC_LLVM_DIR=/path/to/stage0-rustc-llvm \
  nix develop -c sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --arch aarch64

# x86_64
R9_STAGE0_RUSTC_LLVM_DIR=/path/to/stage0-rustc-llvm \
  nix develop -c sh tools/r9-toolchain/scripts/build_stage0_cargo.sh --arch x86_64
```

The script prefers `R9_RUST_SRC/library` (or an explicit
`R9_CARGO_RUST_LIB_SRC`) and falls back to
`$R9_STAGE0_RUSTC_LLVM_DIR/<arch>/sysroot/lib/rustlib/src/rust/library`.
`--dry-run` validates the local queue/spec/linker inputs and prints the
planned commands without writes or network.

## Verification

- `tools/r9-toolchain/scripts/build_stage0_cargo.sh` produces `target/stage0-cargo/<arch>/bin/cargo`,
  both validated by `r9-elfcheck --deny-warnings` (`3 PT_LOADs`, static
  ELF64, no PT_TLS/interp/dynamic).
- `gates/rustc/cargo-live-a64.sh`: boots r9, stages native cargo + rustc
  + rust-lld, builds a vendored multi-crate workspace offline
  (`app -> liba -> libb` + `tiny-ext`) twice and executes the resulting
  ELF (`cargo-live: offline total=42`).
- `gates/rustc/cargo-live-x64.sh`: validates the x86_64 cargo ELF with
  `r9-elfcheck --deny-warnings`; off x86_64-linux it reports
  `GATE-VENUE not-linux` and skips the live q35 leg without claiming a
  live green.
- `pkgs.cargo` publishing: `cargo xtask pkg-publish --arch <aarch64|x86-64>
  --only cargo --elf-dir .../elfs --out .../pkgs.idx --venti-dir .../venti`
  with `SOURCE_DATE_EPOCH=315532800`, then verify the signed `R9PKG01`
  index and Venti blobs with `verify-index` (two runs per arch).
