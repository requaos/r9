# r9-build

Compact, zero-C, offline Cargo-compatible native build driver for r9
(`docs/selfhost-prep-roadmap.md` Stage P2/P4 prep).

The crate has no external dependencies, no network access, and
`#![forbid(unsafe_code)]` throughout.  It parses Cargo manifests, resolves
workspace/path/vendored dependencies and features, computes a deterministic
topological build order, emits `rustc`/`rust-lld` commands (optionally via
`@response` files), caches fingerprints with a safe-Rust BLAKE3
implementation, and executes the build.

## Usage

```sh
cargo test --manifest-path tools/r9-toolchain/crates/r9-build/Cargo.toml

r9-build --manifest-path Cargo.toml --dry-run
r9-build --manifest-path Cargo.toml --vendor-dir vendor
r9-build --manifest-path Cargo.toml --target tools/r9-toolchain/specs/aarch64-unknown-r9.json \
  --sysroot /path/to/r9-sysroot --linker rust-lld \
  --link-script sys/src/libstd_r9/ld/aarch64-r9-user.ld \
  --out-dir target/gates/selfhost-p2b/r9-build-target
```

Environment defaults: `R9_RUSTC`/`RUSTC` for the compiler, `R9_LLD` (or
`R9_LINKER`) for the linker, `R9_SYSROOT` for the sysroot.  Outputs default
under `target/r9-build-<target>/<profile>/` with fingerprints in
`<out-dir>/cache/`; both are gitignored.

## Supported manifests

* `[package]` (`name`, `version`, `edition`), `[lib]` (`name`, `path`,
  `proc-macro`, `crate-type`), `[[bin]]` plus `src/main.rs` / `src/bin/*`
  auto-discovery, `[[bin]] path`.
* `[workspace]` `members` (including `*`/`**` globs), `exclude`,
  `default-members`, `[workspace.dependencies]` with `workspace = true`,
  `[workspace.package]` version/edition inheritance with `workspace = true`,
  root package membership, upward workspace lookup.
* `[dependencies]`: path deps, vendored registry deps resolved from
  `--vendor-dir <dir>` by parsing `<vendor>/<crate>-<version>/Cargo.toml`
  (semver caret/tilde/exact/range/wildcard requirements; `.cargo-checksum.json`
  is optional and fingerprinted when present), `package =` renames,
  `optional`, `default-features`, `features`, and simple
  `[target.'cfg(...)'.dependencies]` selectors (`unix`, `target_os`,
  `target_arch`, `not`/`any`/`all`).
* `[features]` with plain features, `dep:name`, `name/feature`,
  `name?/feature`, implicit optional-dependency features, `default`, CLI
  `--features` and `--no-default-features`.  Feature unification is simple
  and documented: features are unioned globally per package across all
  enabled dependents, and each active feature name is passed as
  `--cfg feature="..."`.
* `[profile.<name>]` `opt-level`, `debug`, `panic`, `lto`, `strip`,
  `codegen-units`, `overflow-checks`; defaults are dev opt-level `0` and
  release `3`.  Build scripts (`build.rs`) and git dependencies fail closed with a
  clear error; compile from path or a vendored copy instead.
* Deterministic topological order with cycle detection:
  `dependency cycle detected: a@0.1.0 [lib:a] -> b@0.1.0 [lib:b] -> ...`.

## Command emission

Every unit is compiled with `rustc` using `--crate-name`,
`--edition`, `--crate-type` (`rlib` for libraries, `bin` for binaries,
`proc-macro` for host proc-macros or the r9 metadata invocation, and
`bin` for r9 static proc-macro servers), `--emit=dep-info,link`
(`--emit=metadata` for the r9 proc-macro metadata invocation), `--target`,
`--sysroot`, profile `-C` flags, `--cfg`, feature cfgs,
`--extern name=path`, `-L dependency=...`, and `--cap-lints allow` for
non-workspace dependencies.

For `r9` targets (`*unknown-r9*` or a spec with `"os": "r9"`):

* the linker defaults to `rust-lld` with `-C linker-flavor=gnu-lld`
  (with `-Z unstable-options`, since that flavor is nightly-only),
  `-zmax-page-size=4096`, `-znoexecstack`, and an optional
  `--link-script` -> `-C link-arg=-T<path>`;
* library crates are compiled with `--crate-type rlib --emit=metadata=-,obj`:
  metadata is captured from stdout into `lib.rmeta` and the object file(s)
  are packed into a deterministic GNU `ar` `.rlib` by `r9-build` itself
  (`src/archive.rs`).  Native r9 `rustc`'s own rlib/rmeta writers use
  cross-directory `fs::rename`, which Plan 9 `wstat` cannot do; the
  `metadata=-,obj` + archive path avoids that rename while still producing a
  normal `.rlib` for native `rustc`/`rust-lld`;
* `proc-macro = true` libraries are built in two steps: a
  `--crate-type proc-macro --emit=metadata` invocation produces
  `<profile>/proc-macro/<crate>.rmeta`, and a static ELF64 server
  invocation (`--crate-type bin --cfg r9_procmacro_srv`) produces
  `<profile>/proc-macro/<crate>.r9pm`.  Dependents receive
  `--extern <name>=<profile>/proc-macro/<crate>.rmeta`; the patched r9 rustc
  finds `<crate>.r9pm` beside that metadata and speaks the out-of-process
  `r9-procmacro-srv` pipe protocol (no `dlopen`, no `.so`, no nonstandard
  `-Z` flag).  Both artifacts participate in the unit fingerprint/cache.

On the host (or non-r9 targets) proc-macro crates are regular
`--crate-type proc-macro` cdylibs and work end-to-end.  When argument lists
exceed `--response-file-threshold` (default 64) or 8 KiB, or with
`--force-response-file`, args are written to `<profile>/rsp/*.rsp`
(one argument per line) and passed as `@<path>`.

`--dry-run` prints the exact deterministic plan without reading/writing
cache or output files.

## Caching and relink

Each unit's fingerprint is a BLAKE3 hash of its rustc arguments, resolved
target/sysroot, source tree (relative path, size, mtime, content hash),
manifest, vendored checksum file, and every dependency's fingerprint and
artifact hash/size.  A unit is skipped only when the fingerprint, output
size, and output BLAKE3 all match; any source, flag, dependency or toolchain
change rebuilds it.  `--relink` forces binary targets to relink while
leaving unchanged dependency libraries cached.

## Cross-building r9-build

```sh
nix develop -c sh tools/r9-toolchain/crates/r9-build/scripts/cross_build.sh
```

Writes only under `target/gates/selfhost-p2b/`: applies the libstd_r9
overlay to a private copy of rust-src, builds r9-build for
`aarch64-unknown-r9` and `x86_64-unknown-r9` with `-Zbuild-std` and the
pinned specs/linker scripts, and checks both outputs with
`r9-elfcheck --deny-warnings`.
