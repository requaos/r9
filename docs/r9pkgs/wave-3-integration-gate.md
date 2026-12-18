# Wave 3 (`R3`): Full `r9pkgs` Integration & Live Venti Upgrade/Rollback Gate

* **Worktree / Branch:** `../wt-pkg-int` / `integ/r9pkgs` (merging `R1A`–`R1F` + `R2` + `integ/stor-10-13` once landed)
* **Depends On:** `R1A`–`R1F`, `R2` (and `docs/storage-root/` `S3` for the live persistent Fossil+Venti root guest leg)
* **Parallelism:** Serial final integration & verification gate.

## Hard Rules
- Preserve `#![forbid(unsafe_code)]` across every crate touched.
- Zero kernel or Venus GL edits.
- NEVER weaken assertions in `nixcfg-parity`, `r9-rebuild`, or the live guest gate — fix root causes!
- NEVER add AI/Claude attribution lines to commit messages. Never run `git push` without owner approval.

---

## Step 1: Merge All Tracks
Create `integ/r9pkgs` from `main` (or `integ/stor-10-13` if integrating together) and merge:
1. `feat/r9pkgs-schema` (`R1A`)
2. `feat/guitools-live-gui` (`R1B`)
3. `feat/app-bar` (`R1C`)
4. `feat/app-paint` (`R1D`)
5. `feat/app-vwhois` (`R1E`)
6. `feat/app-webfs` (`R1F`)
7. `feat/app-r9-git` (`R1G`)
8. `feat/r9pkgs-ventistore` (`R2`)

## Step 2: Static, Parity & Cross-Build Verification (`2x GREEN`)
```sh
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
cargo xtask test-user
cargo xtask test-user
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-pkgstore/Cargo.toml
for prog in migd migctl guitools bar paint vwhois webfs r9-git r9-rebuild; do
    cargo xtask std --arch aarch64 --program "$prog"
    cargo xtask std --arch x86-64 --program "$prog"
done
```

## Step 3: Live Fossil + Venti Declarative Package Switch & Rollback Gate (`2x GREEN`)
Add/run a live guest leg (`gates/aarch64/r9pkgs-switch-r9.expect` + `nix/gates/r9pkgs-switch-r9.sh`, mirroring `fossil-root-r9.sh`) that proves the entire vision end-to-end:
1. Boot guest onto persistent `#S` Fossil + Venti with `R9PKG01` package index staged.
2. **Gen 1 (`r9-rebuild switch`):** Install base + `migd` + `migctl` + `r9-git` + `stats` + `bar` + `paint` + `vwhois` + `webfs` from Venti scores; verify every binary exists in `/bin` and answers cleanly (`migd --version`, `migctl --version`, `git --version` + geometric `git gc` leaving base pack untouched, `vwhois -p glenda`, `webfs` mount on `/mnt/web`, `stats` parses live `/dev/sysstat` & `/dev/swap`, `bar` formats live status).
3. **Gen 2 (`r9-rebuild switch`):** Switch to a second Nix config referencing an updated Venti score for a package (and adding/removing a package); verify `/cfg/r9/current` advances to `gen-0002`, `/bin` reflects the new Venti score, and unchanged daemons kept their PIDs.
4. **Rollback (`r9-rebuild rollback`):** Roll back to `gen-0001`; verify `/bin` immediately restores the **bit-exact** `gen-0001` BLAKE3 binary hash (zero re-downloads), persists across a hard QEMU kill + reboot, and passes **twice consecutively (`2x GREEN`)**!

## Step 4: Closing Report
Report merged commit hashes, `nixcfg-parity` verdict, `xtask check`/`test`/`test-user` (×2), initrd allowlist audit pass, and both consecutive live switch+rollback gate verdicts before requesting owner approval to merge into `main`.
