# Wave 3 (`S3`): Integration, Dual-Disk `arenas+isect` Gate, `flake.nix` Apps & Closure (`STOR-10` + `STOR-13`)

* **Worktree / Branch:** `../wt-stor-int` / `integ/stor-10-13` (merging `feat/stor-10-disk-index` + `feat/stor-13-fossil-root`)
* **Depends On:** `S2A` (`feat/stor-10-disk-index`) and `S2B` (`feat/stor-13-fossil-root`)
* **Parallelism:** Serial final integration — STILL zero kernel or Venus GL overlap!

## Hard Rules
- Preserve `#![forbid(unsafe_code)]` across `venti/`, `fossil/`, `tools/mkfossil/`, `examples/{boot,ventisrv,fossilsrv}/`.
- Do NOT touch `port/`, `aarch64/src/`, `x86_64/src/`, `r9-venus`, `r9-gpui`, `rio`, or `gates/gpu/`.
- NEVER weaken assertions in any gate or test — fix root causes!
- NEVER add AI/Claude attribution lines to commit messages. Never run `git push` without owner approval.

---

## Step 1: Merge Both Tracks
Create `integ/stor-10-13` from `main` and merge:
1. `feat/stor-10-disk-index` (`S1A` + `S2A`)
2. `feat/stor-13-fossil-root` (`S1B` + `S1C` + `S2B`)

## Step 2: Wire Dual-Disk `arenas + isect` into `mkfossil` & Live Fossil-Root Gates
1. Extend `tools/mkfossil/` with optional `--index-out <isect.img> --index-mib <M>` (formatting `R9VIDX01` on `isect.img` and populating via `Fs::format_with_disk_index` + `--verify` reopening both!).
2. Extend `nix/gates/fossil-root-r9.sh` and `nix/gates/fossil-root-r9-x64.sh` to support dual-disk mode (`R9_FOSSIL_DISK_INDEX=1`, default ON):
   - Attach `fossil.img` at `#S/sdF0/data` and `isect.img` at `#S/sdF1/data`.
   - Boot with `bootargs=fossil!#S/sdF0/data!#S/sdF1/data` and a tight `#e/fossilbudget` (e.g. `36` MiB).
   - Verify `/adm/ctl` `stats` prints `index=disk`, write a multi-file burst across Boot 1, hard-kill QEMU, reboot into Boot 2, verify fast tail replay and bit-exact persistence of every written file!

## Step 3: Wire Flake Apps (`flake.nix`)
Add three clean flake apps mirroring `boot-r9-sd*` and `boot-r9-net-smoke-uefi-x64`:
- `boot-r9-fossil-root` (`aarch64` HVF/TCG)
- `boot-r9-fossil-root-x64` (`x86_64` BIOS)
- `boot-r9-fossil-root-uefi-x64` (`x86_64` OVMF UEFI: `export R9_QEMU_ARGV="-bios ${pkgs.OVMF.fd}/FV/OVMF.fd"`)

## Step 4: Verification (`2x GREEN`)
1. Host & static checks (twice consecutively):
```sh
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
cargo xtask test-user
cargo xtask test-user
cargo test --manifest-path tools/mkfossil/Cargo.toml
nix flake check --no-build
```
2. Live `aarch64` two-boot dual-disk Fossil root gate (twice consecutively):
```sh
nix run .#boot-r9-fossil-root
nix run .#boot-r9-fossil-root
```
3. On your `x86_64-linux` host (once Venus GL slot is free):
```sh
nix run .#boot-r9-fossil-root-x64
nix run .#boot-r9-fossil-root-uefi-x64
```
4. Update `.planning/REQUIREMENTS.md` (`STOR-10` and `STOR-13` progress/ticks with exact commit hashes and gate evidence) and present a concise closing report before merging to `main`.
