# Wave 2 (`R2`): Venti `R9PKG01` Package Store, `r9-rebuild` Realizer & Manifest Audit

* **Worktree / Branch:** `../wt-pkg-store` / `feat/r9pkgs-ventistore` (branched from merged `R1A`)
* **Exclusive Scope:** `sys/src/lib/r9-pkgstore/**`, `sys/src/libstd_r9/examples/r9-rebuild/**`, `xtask/src/{pkgstore,multicall,image,main}.rs`, `xtask/manifests/**`
* **Depends On:** `R1A` (`feat/r9pkgs-schema`).

## Hard Rules
- Do NOT touch `port/`, `aarch64/src/`, `x86_64/src/`, `r9-venus`, `r9-gpui`, `rio`, or `gates/gpu/`.
- `#![forbid(unsafe_code)]` across `r9-pkgstore`, `r9-rebuild`, and `xtask`.
- Preserve ALL existing `r9-rebuild` tests (`cargo xtask test-user`) and `xtask::multicall::check` invariants!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~48k Tokens)
1. `docs/r9pkgs/README.md` (locked `R9PKG01` format & layer taxonomy)
2. `sys/src/lib/r9-nixcfg/src/{pkgs,schema}.rs` (from `R1A`)
3. `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,generation,supervisor}.rs`
4. `xtask/src/{image,multicall,main}.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Signed Venti Package Store Codec (`sys/src/lib/r9-pkgstore/`)
Create pure-Rust `#![forbid(unsafe_code)]` crate `r9-pkgstore`:
1. **`PkgIndex` (`R9PKG01`) canonical encoder, parser, and Ed25519 verifier** (`crypto` Ed25519):
   - Records `(name, version, arch, venti_score: [u8; 32], layer, bins: Vec<String>, tree_root: String)`.
   - Fails closed on bad magic, unknown arch, invalid 64-hex score, duplicate package names, or invalid Ed25519 signature.
2. **Pure resolution planner (`resolve_generation_packages(spec: &NodeSpec, index: &PkgIndex)`):**
   - Resolves every name in `boot.initrd.packages`, `environment.systemPackages`, and `environment.sourceTrees` to its pinned `(name, version, venti_score, bins)`.
   - Detects missing packages or arch mismatches fail-closed.
   - Emits deterministic `pkg-manifest.txt` + `gc-roots.scores` (the list of 64-hex Venti scores pinned by this generation so Fossil/Venti GC never sweeps active or rollback-retained package binaries!).

### Task 2: `r9-rebuild` Package Generation Realizer (`examples/r9-rebuild/`)
1. Extend `GenerationRoot::write_generation` (`generation.rs`):
   - When `system.pkgIndex` is configured (or local `/cfg/r9/pkgs.idx` exists), verify & resolve `boot.initrd.packages`, `environment.systemPackages`, and `environment.sourceTrees` via `r9-pkgstore`.
   - Write `gen-NNNN/pkgs.lock` (exact resolved `(name, version, venti_score)` tuples) and `gen-NNNN/gc-roots.scores`.
   - Realize `/cfg/r9/generations/gen-NNNN/sw/<objtype>/bin/<name>` from the Venti-backed store (on live Fossil: zero-copy Venti score link/fetch from `/n/venti/<score>` or local store; in host tests: deterministic store adapter!).
   - Include package `venti_score` digests inside each daemon's `unit_hash` so upgrading a daemon binary (e.g. `migd` 0.1.0 -> 0.2.0) automatically triggers a clean supervisor restart while unchanged daemons stay running!
   - If `boot.initrd.packages` digest differs from the previous generation, emit `initrd-rebuild-required` and rebuild the small `initrd.paq` staging bundle.
2. Extend `r9-rebuild rollback [--to gen-NNNN]`:
   - Atomically switches `/cfg/r9/current` back to the target generation's `/sw/` tree (restoring bit-exact previous Venti-scored binaries immediately with zero re-downloads) and reconciles supervisor units!
   - `r9-rebuild generations` shows generation ID, BLAKE3 digest, package count, and initrd digest.

### Task 3: General Manifest Audit & `xtask` Initrd Allowlist Gate
1. Add `xtask/src/pkgstore.rs` (`cargo xtask pkg-publish --arch <arch> --out <pkgs.idx> --venti-dir <dir>`): builds & hashes all `r9pkgs` binaries, emits a signed `R9PKG01` index.
2. Register `bar`, `paint`, `vwhois`, `webfs`, `r9-git` (also aliased as `git`), `migd`, `migctl`, `fossilsrv`, `ventisrv` in `xtask/src/multicall.rs` (`SINGLE` / `MULTICALL`) as appropriate.
3. Audit `xtask/manifests/{amd64,arm64}/`:
   - Add `migd`, `migctl`, `r9-git` (`git`), `bar`, `paint`, `vwhois`, `webfs`, and all 39 `guitools` tool aliases (`stats`, `clock`, `winwatch`, `colors`, `lens`, `page`, `vt`, etc.) to the general desktop / Fossil rootfs manifests (`rootfs-base.toml`, `rootfs-desktop.toml`, `rootfs-dev.toml` with `/sys/src`).
   - Add an initrd allowlist check in `cargo xtask check` verifying `initrd-*.toml` / `boot-fossil.toml` contain ONLY early-boot allowlisted packages (`boot`, `fossilsrv`, `ventisrv`, `paqfs`, `factotum`, `ipconfig`, `mount`, `bind`, `rc`, `cat`, `ramfs`, `inst`) — zero desktop/test/source bloat!

---

## RED-First Tests & Verification
1. Host unit tests in `r9-pkgstore` (encode/decode/Ed25519 sign+verify, tamper rejection, GC-root extraction) and `r9-rebuild` (install package -> upgrade Venti score -> verify `unit_hash` changes only for upgraded daemon -> `rollback` restores exact v1 binary hash!).
2. Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/lib/r9-pkgstore/Cargo.toml
cargo xtask test-user
cargo xtask test-user
cargo xtask check
cargo xtask clippy
```
Commit cleanly on `feat/r9pkgs-ventistore`.
