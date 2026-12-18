# Wave 1 (`R1A`): `r9pkgs` Catalog, Layer Options & Host/Guest Nix Parity

* **Worktree / Branch:** `../wt-pkg-schema` / `feat/r9pkgs-schema` (from `main`)
* **Exclusive Scope:** `nix/pkgs/r9pkgs.nix`, `nix/modules/r9-node-options.nix`, `sys/src/lib/r9-nixcfg/**`, `tools/nixcfg-parity/**`, `gates/nixcfg/fixtures/**`
* **Parallelism:** Runs 100% in parallel with `R1B`–`R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Edit ONLY files inside `nix/pkgs/`, `nix/modules/r9-node-options.nix`, `sys/src/lib/r9-nixcfg/`, `tools/nixcfg-parity/`, and `gates/nixcfg/fixtures/`.
- `#![forbid(unsafe_code)]` in `r9-nixcfg` and `nixcfg-parity`.
- Maintain strict **1:1 parity** between host `lib.evalModules` (`nix/modules/r9-node-options.nix`) and guest Rust `r9-nixcfg` (`schema.rs`, `merge.rs`, `emit.rs`), including canonical JSON output and `[E_*]` error codes!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~45k Tokens)
1. `docs/r9pkgs/README.md` (locked catalog & option names)
2. `nix/modules/r9-node-options.nix` (boot/services/assertions/canonical JSON sections)
3. `sys/src/lib/r9-nixcfg/src/{schema,merge,emit,lib}.rs`
4. `tools/nixcfg-parity/src/lib.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Canonical `r9pkgs` Catalog (`nix/pkgs/r9pkgs.nix` + `sys/src/lib/r9-nixcfg/src/pkgs.rs`)
1. Define the single canonical package catalog containing every package listed in `docs/r9pkgs/README.md` §2 — explicitly including **`migd`**, **`migctl`**, **`fossilsrv`**, **`ventisrv`**, **`r9-git`** (with `/bin/git` alias), **`stats`** (and all `guitools` sub-aliases), **`bar`**, **`paint`**, **`vwhois`**, **`webfs`**, **`audiomux`**, **`chat-rs`**, **`upas`**, **`doctools`**, and source bundles (`r9-src`, `libstd-r9-src`, `r9-man`, `r9-fonts`, `r9-wallpapers`).
2. Each package record specifies:
   - `name` (canonical attribute name, e.g. `"migd"`, `"bar"`, `"stats"`)
   - `binary_crate` (which ELF provides it, e.g. `"guitools"` for `"stats"`, `"migd"` for `"migd"`)
   - `allowed_layers` (`initrd`, `system`, `source`)
   - `bins` (installed `/<objtype>/bin/<name>` entries)
3. Expose `pkgs` in `r9-nixcfg`'s module argument environment (`{ config, lib, pkgs, ... }:`) so `with pkgs; [ migd migctl stats bar paint vwhois webfs ]` evaluates cleanly to canonical package name strings in BOTH host Nix and guest `r9-nixcfg`!

### Task 2: Layer Options, Role Auto-Wiring & Validation Invariants
Add identically to `nix/modules/r9-node-options.nix` and `sys/src/lib/r9-nixcfg/src/{schema,merge,emit}.rs`:
1. Options:
   - `boot.initrd.profile`: `"local"` | `"net"` | `"install"` (default `"local"`)
   - `boot.initrd.packages`: `listOf str` (default derived from `boot.initrd.profile`: `"local"` -> `["boot", "fossilsrv", "paqfs", "mount", "bind", "rc", "cat"]`; `"net"` adds `["factotum", "ipconfig"]`; `"install"` adds `["inst", "r9-rebuild", "ramfs", "ventisrv"]`)
   - `environment.systemPackages`: `listOf str` (default base set + automatic role contributions)
   - `environment.sourceTrees`: `listOf str` (default `[]`)
   - `system.pkgIndex`: `nullOr str` (default `null`, e.g. `"/cfg/r9/pkgs.idx"` or `"/n/dom/<dom>/pkgs/<arch>.idx"`)
2. Role auto-wiring (additive, deduplicated, deterministically sorted):
   - `services.cpu.migration.enable == true` -> adds `"migd"`, `"migctl"` to `environment.systemPackages`.
   - `services.venti.enable == true` -> adds `"ventisrv"` to `environment.systemPackages`.
   - `services.fossil.enable == true` -> ensures `"fossilsrv"` is in `boot.initrd.packages` AND `environment.systemPackages`.
   - `services.desktop.enable == true` -> adds `"rio"`, `"acme"`, `"sam"`, `"plumber"`, `"stats"`, `"clock"`, `"winwatch"`, `"colors"`, `"bar"`, `"paint"`, `"vwhois"`, `"webfs"` to `environment.systemPackages` and `"r9-fonts"` to `environment.sourceTrees`.
3. Validation error codes (must match verbatim in Nix & Rust):
   - **`E_UNKNOWN_PKG`**: package name not found in `r9pkgs` catalog.
   - **`E_INITRD_FORBIDDEN_PKG`**: non-initrd package (e.g. `r9-src`, `games`, `rio`, `paint`, `migd`) placed in `boot.initrd.packages`.
   - **`E_SOURCE_TREE_INVALID_PKG`**: non-source package placed in `environment.sourceTrees`.
   - **`E_INITRD_MISSING_BOOT`**: `boot.initrd.packages` lacks `"boot"` (or lacks `"fossilsrv"` when `services.fossil.enable` and `boot.initrd.profile == "local"`).
4. Include normalized `boot.initrd`, `environment`, and `system.pkgIndex` in canonical JSON + `emit.rs` so `generation_blake3` deterministically changes whenever any package or layer changes!

---

## RED-First Tests & Verification
1. Add positive & negative fixtures under `gates/nixcfg/fixtures/` and register them in `tools/nixcfg-parity/src/lib.rs`:
   - Positive: `valid-pkgs-layers.nix` (custom `boot.initrd.packages`, `environment.systemPackages` with `migd`, `migctl`, `stats`, `bar`, `paint`, `vwhois`, `webfs`, and `environment.sourceTrees = [ "r9-src" ]`).
   - Positive: `valid-desktop-mig-autowire.nix` (verifying role auto-wiring adds `migd`/`migctl` and `bar`/`paint`/`vwhois`/`webfs`/`stats`).
   - Negative: `invalid-pkg-unknown.nix` (`E_UNKNOWN_PKG`), `invalid-initrd-forbidden-pkg.nix` (`E_INITRD_FORBIDDEN_PKG`), `invalid-source-tree-pkg.nix` (`E_SOURCE_TREE_INVALID_PKG`).
2. Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo xtask check
```
Commit cleanly on `feat/r9pkgs-schema`.
