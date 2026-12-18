# Wave N1 (`N1A`): Boot Root, Storage (`STOR-10`/`13`), Swap, Network, Time & Environment Options

* **Worktree / Branch:** `../wt-nix-n1a` / `feat/nixcfg-boot-storage-net` (branched from merged `N0`)
* **Exclusive Scope:**
  - `nix/modules/r9/{boot-storage,network-time}.nix`
  - `sys/src/lib/r9-nixcfg/src/schema/{boot_storage,network_time}.rs`
  - `gates/nixcfg/fixtures/*-{boot,storage,net,time,env}-*.nix`
* **Parallelism:** Runs 100% in parallel with `N1B` and `N1C`!

## Hard Rules
- Edit ONLY the exclusive files listed above. Do NOT touch `schema/mod.rs`, `r9-node-options.nix`, `merge.rs`, `emit.rs`, `nixcfg-parity/src/lib.rs`, or `r9-rebuild/` (Wave N2 wires `normalizedSpec` + parity registration + `r9-rebuild` in one conflict-free pass!).
- `#![forbid(unsafe_code)]`.
- Every new option MUST have an explicit type, safe default (preserving all existing fixtures untouched!), and `[E_*]` validation code where applicable.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~30k Tokens)
1. `nix/modules/r9/{boot-storage,network-time}.nix` (post-N0)
2. `sys/src/lib/r9-nixcfg/src/schema/{boot_storage,network_time}.rs` (post-N0)
3. `docs/storage-root/README.md` (locked `bootargs=fossil!<dev>[!<isect>]` & `--index` contracts)

---

## Options to Add (1:1 in Both Nix & Rust Submodules)

### 1. Boot Root, Firmware, Swap & Debug (`boot-storage`)
* `boot.root`:
  - `method`: enum `"fossil"` | `"paqfs"` | `"net"` (default `"fossil"` when `services.fossil.enable`, else `"paqfs"`)
  - `device`: `nullOr str` (default `null`, e.g. `"#S/sdF0/data"`)
  - `indexDevice`: `nullOr str` (default `null`, e.g. `"#S/sdF1/data"` for `STOR-10` `R9VIDX01`)
  - `budgetMiB`: `ints.positive` (default `64`, maps to `#e/fossilbudget`)
  - Validation: `E_BOOT_ROOT_DEVICE_REQUIRED` if `boot.root.method == "fossil"` and `device == null && services.fossil.partition == null`.
* `boot.loader.firmware`: enum `"bios"` | `"uefi"` | `"virt"` (default `"virt"` on `aarch64`, `"uefi"` on `x86_64`).
* `boot.swap`:
  - Keep `partition` (`nullOr str`); add `ramTierMiB` (`ints.unsigned`, default `64`) and `encrypted` (`bool`, default `true` — authenticated Tier-2 swap).
* `boot.debug`:
  - `smp`: `ints.positive` (default `2`, range `1..=64`, `E_BOOT_SMP_RANGE`)
  - `flags`: `listOf str` (default `[]`, e.g. `["proc", "net"]`)
  - `console`: enum `"uart"` | `"fbcons"` | `"both"` (default `"uart"`)
  - `aeadLoopback`: `bool` (default `false`)

### 2. Venti & Fossil (`STOR-10` / `STOR-13` Parity in `boot-storage`)
* `services.venti`:
  - Add `budgetMiB` (`ints.positive`, default `64`, `>= 36` floor -> `E_VENTI_BUDGET_MIN`), `gcInterval` (`str`, default `"24h"`), `trimEnable` (`bool`, default `true`).
* `services.fossil`:
  - Add `indexPartition` (`nullOr str`, default `null`, for `--index`), `budgetMiB` (`ints.positive`, default `64`, `>= 36` -> `E_FOSSIL_BUDGET_MIN`), `rbacPolicy` (`nullOr str`, default `null`), `rbacKey` (`nullOr str`, default `null`), `ctlPath` (`str`, default `"/adm/ctl"`).
  - Validation: `E_FOSSIL_RBAC_KEY_REQUIRED` if `rbacPolicy != null` and `rbacPolicy` is not an absolute path (validate absolute paths for `rbacPolicy`/`rbacKey`/`ctlPath`).

### 3. Networking, Time & Global Environment (`network-time`)
* `networking`:
  - `nameservers`: `listOf str` (default `[]`)
  - `dhcp.enable`: `bool` (default `false`)
  - `ipv6.slaac`: `bool` (default `true`)
  - `ndb.extraLines`: `listOf str` (default `[]`)
* `time`:
  - `timeZone`: `str` (default `"UTC"`, `E_INVALID_TIMEZONE` if empty/contains `..` or control bytes)
  - `ntp.enable`: `bool` (default `true`)
  - `ntp.servers`: `listOf str` (default `[]`)
* `environment`:
  - `variables`: `attrsOf str` (default `{}`, global `#e` key/value pairs; `E_ENV_VAR_NAME` rejecting empty/`/`/NUL names)
  - `namespace.extraBinds`: `listOf str` (default `[]`, declarative `/lib/namespace` `bind`/`mount` lines; `E_NAMESPACE_LINE` rejecting control chars/newlines)

---

## RED-First Fixtures & Verification
Add positive & negative `.nix` fixtures under `gates/nixcfg/fixtures/`:
- `valid-boot-storage-full.nix`, `valid-net-time-env.nix`
- `invalid-boot-root-missing-dev.nix` (`E_BOOT_ROOT_DEVICE_REQUIRED`), `invalid-venti-budget-low.nix` (`E_VENTI_BUDGET_MIN`), `invalid-env-var-name.nix` (`E_ENV_VAR_NAME`).
Add unit tests inside `boot_storage.rs` and `network_time.rs` and verify:
```sh
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo xtask check
```
Commit cleanly on `feat/nixcfg-boot-storage-net`.
