# Wave 2 (`S2B`): Live Two-Boot Fossil Root Gates — ARM64, x86_64 BIOS & OVMF UEFI (`STOR-13`)

* **Worktree / Branch:** `../wt-stor-13` / `feat/stor-13-fossil-root` (branched from `main`, merging `feat/stor-13-mkfossil` + `feat/stor-13-boot-fossil`)
* **Exclusive Scope:** `gates/{aarch64,x86_64}/fossil-root-r9.expect`, `nix/gates/fossil-root-r9{,-x64}.sh` (plus minimal `boot-fossil` image-name support in `xtask/src/image.rs` ONLY if `cargo xtask image --image boot-fossil` needs it)
* **Parallelism:** Runs 100% in parallel with `S2A` and Venus GL bringup.

## Hard Rules
- Do NOT touch `port/`, `aarch64/src/`, `x86_64/src/`, `venti/`, `fossil/`, `r9-venus`, `r9-gpui`, `rio`, or `gates/gpu/`.
- Mirror the exact battle-tested structure of `nix/gates/sd-r9.sh` and `nix/gates/sd-r9-x64.sh` (including QEMU cleanup traps, `R9_ACCEL`, `R9_MEM`, `R9_UEFI=1` / `R9_QEMU_ARGV`, keeping artifacts on failure and removing on pass).
- NEVER weaken assertions — QEMU MUST be killed outright between Boot 1 and Boot 2 to prove real crash persistence!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~30k Tokens)
1. `nix/gates/sd-r9.sh` & `gates/aarch64/sd-r9.expect`
2. `nix/gates/sd-r9-x64.sh` & `gates/x86_64/sd-r9.expect`
3. `tools/mkfossil/src/main.rs` (locked CLI from `S1B`)
4. `sys/src/libstd_r9/examples/boot/src/lib.rs` (locked `fossil!<dev>` contract from `S1C`)
5. `xtask/manifests/{amd64,arm64}/boot-fossil.toml` (from `S1C`)

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: `aarch64` Live Two-Boot Fossil Root Gate (`nix/gates/fossil-root-r9.sh` + `gates/aarch64/fossil-root-r9.expect`)
1. Assemble `target/images/aarch64/bootfs.stage` (normal OS tree) and `target/images/aarch64/boot-fossil.paq` (tiny 3-binary initrd containing ONLY `/boot/{boot,fossilsrv,paqfs}`!).
2. Build `tools/mkfossil` and pack `bootfs.stage` into a `128 MiB` raw `fossil.img` with `--verify`.
3. Patch DTB `chosen/bootargs` with `fdtput` to include `bootargs=fossil!#S/sdF0/data` (and `init=/boot/boot`).
4. Attach `fossil.img` as `virtio-blk-pci-non-transitional` (modern virtio-blk `#S/sdF0/data`) on `virt,gic-version=3`, `-smp 2`, `-m 1024M` (HVF on Darwin arm64, TCG elsewhere).
5. **Boot 1 (`fossil-root-r9.expect`):**
   - Assert serial prints `fossil...` and `version...` (FAIL if `paqfs...` appears!).
   - Reach `rc` prompt `% ` (proving `/arm64/init` and `/bin/rc` booted from Fossil, since they are NOT in `boot-fossil.paq`!).
   - Run:
     - `echo fossil-persist-ok > /usr/glenda/stor13.txt`
     - `cat /usr/glenda/stor13.txt` -> assert `fossil-persist-ok`
     - `echo snap > /adm/ctl` (or trigger Fossil flush/snapshot via `/adm/ctl`)
     - `echo BOOT1-OK`
   - **Kill QEMU outright** (hard crash-persistence check).
6. **Boot 2 (same `fossil.img`):**
   - Boot again with the same `boot-fossil.paq` + `fossil.img`.
   - Assert `fossil...version...` and `% `.
   - Run `cat /usr/glenda/stor13.txt` -> assert `fossil-persist-ok` persisted across hard kill!
   - Run `echo boot2-write-ok > /usr/glenda/stor13-b2.txt && cat /usr/glenda/stor13-b2.txt` -> assert `boot2-write-ok`.
   - Print `FOSSIL-ROOT-PASS` and exit `0`.

### Task 2: `x86_64` Live Two-Boot BIOS + OVMF UEFI Gate (`nix/gates/fossil-root-r9-x64.sh` + `gates/x86_64/fossil-root-r9.expect`)
1. Mirror `nix/gates/sd-r9-x64.sh` for `q35` (`-smp 2`, `-m ${R9_MEM:-512M}`, modern `virtio-blk-pci-non-transitional` carrying `fossil.img` packed from `chain.stage` via `mkfossil --verify`, ISO built from minimal `boot-fossil.paq` with `bootargs=fossil!#S/sdF0/data`).
2. Honor `R9_QEMU_ARGV` (so passing `-bios ${OVMF.fd}` runs the identical two-boot Fossil root gate under **OVMF UEFI**, closing the UEFI half of `STOR-13`!) and `R9_MEM=8G` (high-frames / above-4G BAR!).
3. Drive identical Boot 1 (write + snap + hard kill) -> Boot 2 (verify persistence + second write) via `gates/x86_64/fossil-root-r9.expect`.

---

## Verification (`2x GREEN`)
1. Lint all scripts:
```sh
bash -n nix/gates/fossil-root-r9.sh
bash -n nix/gates/fossil-root-r9-x64.sh
```
2. Run the live `aarch64` two-boot Fossil root gate **TWICE consecutively** on Darwin arm64 (both HVF and TCG if time permits):
```sh
nix develop -c nix/gates/fossil-root-r9.sh
nix develop -c nix/gates/fossil-root-r9.sh
```
Both runs MUST print `FOSSIL-ROOT-PASS`!
Commit cleanly on `feat/stor-13-fossil-root`.
