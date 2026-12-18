# Wave N0 (`N0`): Zero-Behavior-Change Modular Split (`nix/modules/r9/` & `r9-nixcfg/src/schema/`)

* **Worktree / Branch:** `../wt-nix-n0` / `feat/nixcfg-module-split` (from `main`)
* **Exclusive Scope:** `nix/modules/r9-node-options.nix`, `nix/modules/r9/*.nix`, `sys/src/lib/r9-nixcfg/src/schema/**`
* **Parallelism:** Serial foundation. Unlocks 3× parallel Wave N1 with zero merge conflicts!

## Hard Rules
- **STRICT ZERO BEHAVIOR CHANGE.** Do NOT add, rename, or remove any option, default, error code, or JSON key in Wave N0! Every existing fixture in `tools/nixcfg-parity/` and every unit test in `r9-nixcfg` / `r9-rebuild` must produce **byte-identical** canonical JSON and BLAKE3 generation digests before and after this split.
- `#![forbid(unsafe_code)]` across `r9-nixcfg`.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~45k Tokens)
1. `nix/modules/r9-node-options.nix`
2. `sys/src/lib/r9-nixcfg/src/schema.rs`
3. `nix/lib/eval-r9-fleet.nix` (verify how `r9-node-options.nix` is imported)

---

## Tasks

### Task 1: Split `nix/modules/r9-node-options.nix` into 5 Domain Submodules
Create `nix/modules/r9/` containing:
1. `nix/modules/r9/boot-storage.nix`: `boot.*`, `services.venti.*`, `services.fossil.*` options & assertions.
2. `nix/modules/r9/network-time.nix`: `networking.*`, `environment.*` options & assertions.
3. `nix/modules/r9/security-mesh.nix`: `mesh.*`, `services.cpu.*`, `services.dmz.*`, `services.ccAgent.*` options & assertions.
4. `nix/modules/r9/desktop-apps.nix`: `services.gpu.*`, `services.desktop.*`, `services.audio.*`, `services.r9sl.*` options & assertions.
5. `nix/modules/r9/programs-users.nix`: `users.*` (and placeholder `programs.*` / `time.*` seam ready for N1).

Keep `nix/modules/r9-node-options.nix` as the single public entry point (`imports = [ ./r9/boot-storage.nix ./r9/network-time.nix ./r9/security-mesh.nix ./r9/desktop-apps.nix ./r9/programs-users.nix ];`) holding `system.*` and `system.build.normalizedSpec`, so **zero callers (`eval-r9-fleet.nix`, `flake.nix`, `nixcfg-parity`) need to change their import path!**

### Task 2: Split `sys/src/lib/r9-nixcfg/src/schema.rs` into Mirrored Rust Submodules
Replace `schema.rs` with `sys/src/lib/r9-nixcfg/src/schema/`:
1. `schema/mod.rs`: `OPTION_ROOT`, `NodeSpec`, `ServiceRoles`, shared leaf/group helpers, and public API re-exports (identical public API!).
2. `schema/boot_storage.rs`: `BOOT_*`, `VENTI*`, `FOSSIL*` option trees & structs.
3. `schema/network_time.rs`: `NETWORKING`, `ENVIRONMENT` option trees & structs.
4. `schema/security_mesh.rs`: `AUTHORITY`, `JOIN`, `DISCOVER`, `CPU*`, `DMZ*`, `CC_AGENT` option trees & structs.
5. `schema/desktop_apps.rs`: `GPU*`, `DESKTOP*`, `AUDIO`, `R9SL` option trees & structs.
6. `schema/programs_users.rs`: `USERS` option tree & structs.

---

## Verification (`2x GREEN`, Byte-Identical Parity)
Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo xtask test-user
cargo xtask check
cargo xtask clippy
nix flake check --no-build
```
Commit cleanly on `feat/nixcfg-module-split`.
