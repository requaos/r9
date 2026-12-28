> **Historical planning note:** This wave document records an earlier design
> pass and its option names/arguments are superseded by the canonical
> implementation. Use the generated option reference and
> [mesh/RBAC documentation](../mesh/rbac-and-quotas.md) for current schema and
> validation rules; do not apply legacy option names from this file.

# Wave N1 (`N1B`): Security (`factotum`/`rbac`), Identity (`roads`/`enrollsrv`/`crlsync`), Mesh & Migration Options

* **Worktree / Branch:** `../wt-nix-n1b` / `feat/nixcfg-sec-mesh-mig` (branched from merged `N0`)
* **Exclusive Scope:**
  - `nix/modules/r9/security-mesh.nix`
  - `sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs`
  - `gates/nixcfg/fixtures/*-{sec,roads,enroll,crl,mig}-*.nix`
* **Parallelism:** Runs 100% in parallel with `N1A` and `N1C`!

## Hard Rules
- Edit ONLY the exclusive files listed above. Do NOT touch `schema/mod.rs`, `r9-node-options.nix`, `merge.rs`, `emit.rs`, `nixcfg-parity/src/lib.rs`, or `r9-rebuild/`.
- `#![forbid(unsafe_code)]`.
- Enforce the no-inline-secrets invariant (`E_INLINE_SECRET_FORBIDDEN`) across every new key/vault/token option!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~30k Tokens)
1. `nix/modules/r9/security-mesh.nix` (post-N0)
2. `sys/src/lib/r9-nixcfg/src/schema/security_mesh.rs` (post-N0)
3. `sys/src/libstd_r9/examples/{migd,crlsync,roadssrv,enrollsrv}/src/main.rs` (skim real CLI flags!)

---

## Options to Add (1:1 in Both Nix & Rust Submodules)

### 1. Security (`security.factotum.*` & `security.rbac.*`)
* `security.factotum`:
  - `vaultPath`: `nullOr str` (default `null`, e.g. `"/cfg/r9/factotum.vault"`)
  - `vaultVersion`: enum `"v1"` | `"v2"` (default `"v2"`)
  - `noiseIkV2.enable`: `bool` (default `true`)
  - `autoReloadCrl`: `bool` (default `true`)
  - `residentProfile`: `nullOr str` (default `null`)
  - `supervise`: `bool` (default `true`)
* `security.rbac`:
  - `enable`: `bool` (default `false`)
  - `policyPath`: `nullOr str` (default `null`, absolute path when enabled -> `E_RBAC_POLICY_REQUIRED`)
  - `trustKeyPath`: `nullOr str` (default `null`, absolute path or 64-hex Ed25519 pubkey)
  - `membershipPath`: `nullOr str` (default `null`)

### 2. Identity & Revocation Daemons (`services.roads`, `services.enrollsrv`, `services.crlsync`)
* `services.roads` (`roadssrv`):
  - `enable`: `bool` (default `false`)
  - `listenAddr`: `str` (default `"tcp!*!17044"`)
  - `issuerUrl`: `nullOr str` (default `null`, required when enabled -> `E_ROADS_ISSUER_REQUIRED`)
  - `storePath`: `str` (default `"/cfg/r9/roads"`)
  - `crlPublishIntervalSec`: `ints.positive` (default `300`)
* `services.enrollsrv` (`enrollsrv`):
  - `enable`: `bool` (default `config.services.dmz.enroll.enable`)
  - `listenAddr`: `str` (default `"tcp!*!17038"`)
  - `ticketStorePath`: `str` (default `"/cfg/r9/enroll/tickets"`)
  - `certTtlHours`: `ints.positive` (default `720`)
  - `offlineV2.enable`: `bool` (default `true`)
* `services.crlsync` (`crlsync`):
  - `enable`: `bool` (default `config.mesh.join.enable`)
  - `pollIntervalSec`: `ints.positive` (default `60`)
  - `sources`: `listOf str` (default `[]`)
  - `targetPath`: `str` (default `"/cfg/r9/revoked.roar"`)

### 3. Mesh Discovery & Live Process Migration (`mesh.discover.*`, `services.cpu.migration.*`)
* `mesh.discover`:
  - Keep `enable` & `autoMountDom`; add `unhealthyAfterSec` (`ints.positive`, default `30`), `deadAfterSec` (`ints.positive`, default `330`, `E_DISCOVER_TIMEOUT_ORDER` requiring `deadAfterSec > unhealthyAfterSec`), `softUnionMounts` (`bool`, default `true`), `meshScale` (`nullOr str`, default `null` -> `meshscale=` boot token).
* `services.cpu.migration` (`migd` — synced to landed `d31363be`!):
  - Keep `enable` & `maxConcurrentIn`; add:
  - `listenAddr`: `str` (default `"0.0.0.0:564"` or `"0.0.0.0:17039"`, consistent with `generation.rs`)
  - `mode`: enum `"live"` | `"sim"` (default `"live"`)
  - `maxPreCopyRounds`: `ints.positive` (default `8`, range `1..=32`, `E_MIG_ROUNDS_RANGE`)
  - `stopAndCopyThresholdPages`: `ints.positive` (default `256`)
  - `cutoverDeadlineMs`: `ints.positive` (default `2000`)
  - `allowV3Principal`: `bool` (default `true`)
  - `evacuateOnDrain`: `bool` (default `true`)

---

## RED-First Fixtures & Verification
Add positive & negative `.nix` fixtures under `gates/nixcfg/fixtures/`:
- `valid-sec-roads-mig.nix`
- `invalid-sec-rbac-missing-policy.nix` (`E_RBAC_POLICY_REQUIRED`), `invalid-roads-missing-issuer.nix` (`E_ROADS_ISSUER_REQUIRED`), `invalid-discover-timeout-order.nix` (`E_DISCOVER_TIMEOUT_ORDER`), `invalid-mig-rounds.nix` (`E_MIG_ROUNDS_RANGE`).
Add unit tests in `security_mesh.rs` and run:
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo xtask check
```
Commit cleanly on `feat/nixcfg-sec-mesh-mig`.
