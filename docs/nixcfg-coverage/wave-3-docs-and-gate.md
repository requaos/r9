# Wave N3 (`N3`): Mechanical Option Reference, Coverage Gate & Live Verification (`2x GREEN`)

* **Worktree / Branch:** `../wt-nix-n3` / `integ/nixcfg-coverage` (from merged `N2`)
* **Depends On:** `N2` (`feat/nixcfg-parity-rebuild`).

## Hard Rules
- Zero kernel or Venus GL edits.
- `#![forbid(unsafe_code)]`.
- NEVER weaken any parity fixture or live gate assertion!
- NEVER add AI/Claude attribution lines to commit messages. Never run `git push` without owner approval.

---

## Step 1: Mechanical Completeness Test & Generated Option Reference
1. Add a host test in `sys/src/lib/r9-nixcfg/` (and `tools/nixcfg-parity/`) that walks **every leaf option** in `OPTION_ROOT` AND **every leaf option** declared in `nix/modules/r9/*.nix` and asserts:
   - The two option-path sets are **100% identical** (zero options in Nix missing from Rust, zero options in Rust missing from Nix!).
   - Every leaf option is projected into `normalizedSpec` (zero dead/dropped options!).
   - Every `services.<x>.enable` option is exercised by at least one positive fixture AND produces a unit or config artifact in `r9-rebuild`!
2. Generate `docs/r9-nix-options-reference.md` listing every option path, type, default, validation `[E_*]` code, and `r9-rebuild` effect (grouped cleanly by domain: `system`, `boot`, `environment`, `networking`, `time`, `mesh`, `security`, `services`, `programs`, `users`).

## Step 2: Full Static, Parity & Cross-Build Verification (`2x GREEN`)
```sh
nix flake check --no-build
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
cargo xtask test-user
cargo xtask test-user
cargo xtask std --arch aarch64 --program r9-rebuild
cargo xtask std --arch x86-64 --program r9-rebuild
```

## Step 3: Live Guest Verification (`2x GREEN`)
Run the existing live `r9-rebuild` switch/rollback gate (from `12823f02` / `nix/gates/r9pkgs-switch-r9.sh` or `gates/mig/`) with a configuration exercising the expanded options (`boot.root`, `services.fossil.indexPartition`, `services.cpu.migration`, `services.desktop.bar`, `services.webfs`, `programs.git`, `time.timeZone`, `environment.variables`) and confirm `r9-rebuild check`, `switch`, and `rollback` pass **twice consecutively (`2x GREEN`)**!

## Step 4: Closing Report
Report exact commit hashes, total option count (Nix == Rust == `normalizedSpec`), `nixcfg-parity` fixture count, `xtask check`/`test`/`test-user` (×2), and live switch/rollback transcripts, and await owner approval before merging `integ/nixcfg-coverage` into `main`.
