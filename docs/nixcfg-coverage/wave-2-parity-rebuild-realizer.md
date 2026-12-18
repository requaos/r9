# Wave N2 (`N2`): 100% `normalizedSpec` Parity Lock & Complete `r9-rebuild` Realization

* **Worktree / Branch:** `../wt-nix-n2` / `feat/nixcfg-parity-rebuild` (merging `N1A`, `N1B`, `N1C` over `N0`)
* **Exclusive Scope:** `nix/modules/r9-node-options.nix`, `sys/src/lib/r9-nixcfg/src/{schema/mod,merge,emit,pkgs}.rs`, `tools/nixcfg-parity/**`, `sys/src/libstd_r9/examples/r9-rebuild/**`
* **Depends On:** `N1A`, `N1B`, `N1C`.

## Hard Rules
- Do NOT touch `port/`, `aarch64/src/`, `x86_64/src/`, `r9-venus`, `r9-gpui`, `rio`, or `gates/gpu/`.
- `#![forbid(unsafe_code)]` across `r9-nixcfg`, `nixcfg-parity`, and `r9-rebuild`.
- Every single existing fixture in `tools/nixcfg-parity/` MUST stay green!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~50k Tokens)
1. `nix/modules/r9-node-options.nix` + `nix/modules/r9/*.nix`
2. `sys/src/lib/r9-nixcfg/src/{schema/mod.rs,merge.rs,emit.rs,pkgs.rs}`
3. `tools/nixcfg-parity/src/lib.rs`
4. `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,generation,supervisor}.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Project **100%** of Options into `normalizedSpec`, `NodeSpec` & `emit.rs`
1. Wire every new option from `N1A`, `N1B`, and `N1C` **AND** every previously-dropped option (`boot.loader.*`, `boot.swap.partition`, `boot.disks.devices`, `networking.interfaces`, `mesh.authority.crlValidityHours`, `mesh.discover.*`, `services.venti.bloomMiB`, `services.cpu.migration.maxConcurrentIn`, `services.gpu.devices`, `services.desktop.windowManager`, `services.desktop.plumber.*`, `services.audio.hwDelayMs`, `services.r9sl.{kernel,initramfs,sharedMounts}`, `services.ccAgent.enable`, `users.principals`, `users.users`) into BOTH:
   - `nix/modules/r9-node-options.nix` (`system.build.normalizedSpec`)
   - `sys/src/lib/r9-nixcfg/src/schema/mod.rs` (`NodeSpec` + `to_canonical_json()`) and `emit.rs`.
2. Update role auto-wiring in `r9pkgs.nix` & `r9-nixcfg/src/pkgs.rs` so enabling `services.roads`, `services.enrollsrv`, `services.crlsync`, `services.webfs`, `services.upas`, `services.desktop.bar`, `services.desktop.fbcons`, `services.audio.mux`, `services.chat`, `services.r9sl`, `programs.git`, or `users.users.<name>.packages` automatically ensures those `r9pkgs` are included in `environment.systemPackages`!
3. Register ALL new positive and negative fixtures from `N1A`, `N1B`, and `N1C` in `tools/nixcfg-parity/src/lib.rs` and prove **100% 1:1 Nix ↔ Rust JSON parity**!

### Task 2: Fix Stale Daemon Units & Realize Every Service in `r9-rebuild/src/generation.rs`
Update `compile_units()` and generation artifacts in `sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs`:
1. **Fix stale CLI paths/flags to match our real landed Rust daemons:**
   - `venti`: `/bin/ventisrv --dev <arena> [--index <isect>] --listen <addr>` (keep `svc/venti.cfg` hash input for config continuity).
   - `fossil`: `/bin/fossilsrv --dev <partition> [--index <indexPartition>] --budget <budgetMiB> [--rbac <rbacPolicy> --rbac-key <rbacKey>] --ctl <ctlPath> --listen <listenAddr>`.
   - `migd`: `/bin/migd --serve --<mode> --listen <listenAddr>` (replaces stale `-a tcp!*!17039`).
   - `discover`: emit ONLY when `spec.mesh.discover.enable == true` (passing timeout flags cleanly).
2. **Emit real service units & config files for every newly covered service:**
   - `services.roads.enable` -> `roadssrv` unit
   - `services.enrollsrv.enable` -> `enrollsrv` unit
   - `services.crlsync.enable` -> `crlsync` unit
   - `services.desktop.plumber.enable` -> `plumber` unit + `svc/plumbing`
   - `services.desktop.bar.enable` -> `bar` unit (`-p <pos> -s <sep> ...`)
   - `services.desktop.fbcons.enable` -> `fbcons` unit
   - `services.webfs.enable` -> `webfs` unit (`-m <mountPoint> -s <srvName> -A <userAgent>`)
   - `services.upas.enable` -> `upas` / IMAP unit + `svc/upas.cfg`
   - `services.audio.mux.enable` -> `audiomux` unit
   - `services.chat.enable` -> `chat-rs` unit
   - `services.r9sl.enable` -> `r9sl` unit + `svc/r9sl.cfg`
   - `services.ccAgent.enable == "always"` (or `"auto"` marker) -> `r9-cc` unit
   - `programs.git.enable` -> emit `svc/git.cfg` (`geometricFactor`, `packCacheMiB`, `allowFullRepack`, `defaultBranch`, `userName`, `userEmail`)
   - `time.timeZone` -> emit `svc/timezone`
   - `environment.variables` -> emit `svc/env.seed`
   - `environment.namespace.extraBinds` -> emit `svc/namespace.extra`
   - `boot.root.*` / `boot.debug.*` -> emit `svc/plan9.ini.frag` (including `bootargs=fossil!<dev>[!<isect>]`, `fossilbudget=<MiB>`, `meshscale=`, `debug=`).
3. Ensure every emitted `argv` respects `MAX_SAFE_ARGV_LEN` (or update unit tests cleanly if any existing `r9-rebuild` test pinned the old `/bin/venti/venti` string — document every updated test expectation clearly!).

---

## Verification (`2x GREEN`)
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo xtask test-user
cargo xtask test-user
cargo xtask check
cargo xtask clippy
```
Commit cleanly on `feat/nixcfg-parity-rebuild`.
