# Wave LB-3: the image, the venue, the launcher and the driver prelude (`D-16`, `D-19`)

* **Worktree / branch:** `../wt-lb3` / `feat/launch-base-launcher` (from `main` after `LB-1` lands)
* **Exclusive scope:** `nix/launch/**`, the `r9-vm` app and the alias lines of `flake.nix`, `nix/gates/{fossil-root-r9,fossil-root-r9-x64,r9pkgs-switch-r9,r9pkgs-switch-r9-x64}.sh` (retired here), `gates/nix/**` (the configurations), `xtask/src/pkgstore.rs` (publishing a closure), `.github/workflows/gates.yml` (new jobs only), `docs/r9-x64-gate-venues.md`.
* **Depends on:** `LB-1` (the bootstrap, `boot-activate`, the hooks, the stub rule). Runs in parallel with `LB-2`.
* **2026-12-19 (D-26, taken on the plan's report; `docs/r9-desktop-convergence-plan.md` §3):** this wave is split between two hosts — Task 1 (`r9Image`) on the aarch64 host, with the desktop as the builder's first customer; Tasks 2–6 on the x86_64 host. The two meet where the launcher boots an image the builder made.

## Hard rules
- **Zero kernel edits**, and zero edits under `port/`, `sys/src/libstd_r9/examples/r9-rebuild/` (its host binary is used, not changed).
- **The venue is host-side Nix, never an r9 option**: nothing in this wave is added to `nix/modules/r9/*.nix` or to the Rust schema, so the parity gate's 100% rule is not touched.
- **No job name and no pass marker changes.** The `boot-r9-<series>` apps stay; each becomes one line.
- **Nothing is composed by hand in shell again.** What `nix/gates/r9pkgs-switch-r9.sh` does in its 200 lines becomes the image builder's first draft, then the script is retired.
- **Measure before the family moves.** The TCG time to `r9-system: ready` on a suite-sized image is this wave's closing number (Task 6).
- No AI attribution in commits. No push without the owner's word.

## Read first (context budget ~40k tokens)
1. `nix/gates/r9pkgs-switch-r9.sh`, `nix/gates/fossil-root-r9{,-x64}.sh`, `nix/gates/smoke-r9-x64.sh` (the ISO compose and the two-leg spawn).
2. `flake.nix`: `mkScriptApp` (28–41), `iso-builder` (63–140), the kernel packages (464–710), the apps (975–1620).
3. `xtask/src/pkgstore.rs:131-256` (`pkg-publish`), `tools/mkfossil/src/lib.rs` (what a stage may contain).
4. `docs/r9-x64-gate-venues.md` (the wall clocks to beat), `docs/storage-root/README.md` (the bootargs grammar).

---

## Tasks (RED → Implement → 2× GREEN)

### Task 1 — `r9Image`: a root disk from a configuration (`nix/launch/image.nix`)
Inputs: the configuration, the architecture, the kernel profile. Steps, each a pure derivation or a step of one:
1. The package closure of the configuration (`environment.systemPackages`, `boot.initrd.packages`, `environment.sourceTrees`), evaluated on the host; `cargo xtask pkg-publish` over it (`--only`), producing the signed `pkgs.idx` and the score-named blobs.
2. The base tree of the contract (`README.md` §2), `/cfg/r9/configuration.nix` with the publisher's public key written into `mesh.join.rootCaPub`, `/cfg/r9/pkgs.idx`, `/cfg/r9/pkgs-store/<score>`.
3. By default (`D-16`) the host binary of `r9-rebuild`: `install --config <stage>/cfg/r9/configuration.nix --root <stage> --yes`, so `gen-0001` and `/cfg/r9/current` exist before the first boot. `system.pkgIndex` is rooted under `--root` (`generation.rs:1698-1733`); the bind is a no-op off r9; a missing blob is `LB-1`'s error. `bootstrap = true` on an image skips this step and leaves the first boot to the guest.
4. `mkfossil --from <stage> --out root.img --size-mib <n> --verify` (and the index image where the configuration names one). The image is content-addressed: the same configuration and closure build once.
**Pins:** an image whose configuration names one package; the guest's `/cfg/r9/generations/gen-0001/sw/<objtype>/bin/<name>` is byte-equal to the published blob; an image with a missing blob fails the build, never the boot.

### Task 2 — the venue (`nix/launch/venue.nix`) and the launcher (`r9-vm`)
1. The venue's fields (`README.md` §2) and today's overrides mapped onto them: `R9_ACCEL` → `accel`, `R9_CPU` → `cpu`, `R9_SMP` → `smp`, `R9_MEM` → `memory`, `R9_QEMU_ARGV` → `qemuArgs`, `R9_ISO_APPEND` → extra kernel parameters, `R9_REQUIRE` → `require`, `R9_UEFI` → `firmware`, `R9_GPU_DEVICE` → `gpu`.
2. The boot artifact by `system.arch` and `boot.loader.firmware`: an ISO with GRUB (`iso-builder`, `--append`), an ISO with the EFI entry under OVMF, or kernel + a DTB patched with the initrd cells and `/chosen/bootargs`.
3. The boot string, assembled from `boot.root.method`, `boot.root.device`, `boot.root.indexDevice`, `boot.root.budgetMiB`, `boot.service`, `boot.kernelParams`, the bootstrap's `init=`, and `r9_config=` when the image bootstraps: asserted at build time to be at most 256 bytes and 32 pairs.
4. The root disk at PCI slot 3, data disks from slot 4; a fresh copy of the image per boot unless `persistRoot` is set.
5. `nix run .#r9-vm -- <configuration> [--arch <arch>] [--set venue.<field>=<value>]…` prints the QEMU arguments to a file and runs the prelude.

### Task 3 — the driver prelude (`nix/launch/prelude.expect`)
Spawn from the launcher's argument file; the capture under `target/gates/<series>/`; the survivor sweep with the run tag; a timeout per stage sized for TCG; the three failures (a kernel panic, `r9-system: FAIL`, a timeout); the hand-over on `r9-system: ready gen-NNNN`. A series' driver keeps only its interactive tail and what is the venue's — killing QEMU between two boots.

### Task 4 — five configurations, and no bespoke shell
Under `gates/nix/`: `fossil-root-a64.nix`, `fossil-root-x64.nix`, `fossil-root-uefi-x64.nix`, `r9pkgs-switch-a64.nix`, `r9pkgs-switch-x64.nix`. Each gate's procedure becomes its hooks (the write-and-snapshot of one boot, the read-back of the next) and its driver shrinks to the prelude's tail. **Pins:** each reproduced gate's capture carries every line its retired script's capture carried. Retire `nix/gates/fossil-root-r9.sh`, `fossil-root-r9-x64.sh` and the two switch scripts.

### Task 5 — CI
Jobs for the five (`boot-r9-fossil-root`, `-x64`, `-uefi-x64`, `boot-r9-r9pkgs-switch`, `-x64`): none is a job today. The minimal `fossil-root` job is placed first in `gates.yml`, because after `LB-4` every gate stands on it.

### Task 6 — the measurement `LB-4` waits for
Build the `std-suite-x64` package set as an image (the largest there is) and record, on the owner's KVM host under TCG and on a CI runner: the image build's wall clock, the time from QEMU's start to `r9-system: ready`, and the same gate's time today. Also record the reproduced gates' wall clocks against the retired scripts' (the Fossil-root gate took 3m33s–5m20s a leg on this host on 2026-12-18, most of it the script's own image assembly).

---

## Verification (2× GREEN)
```sh
nix flake check --no-build
nix run .#r9-vm -- gates/nix/fossil-root-x64.nix          # twice
nix run .#r9-vm -- gates/nix/fossil-root-uefi-x64.nix      # twice
nix run .#r9-vm -- gates/nix/fossil-root-a64.nix           # twice, TCG here
nix run .#r9-vm -- gates/nix/r9pkgs-switch-x64.nix         # twice
nix run .#r9-vm -- gates/nix/r9pkgs-switch-a64.nix         # twice, TCG here
nix run .#boot-r9-smoke && nix run .#boot-r9-smoke-x64     # the paqfs gates, unchanged
```
The last line is the regression proof: a gate that has not moved boots exactly as before, with the bootstrap absent from its root.

Commit cleanly on `feat/launch-base-launcher` and report the hashes, the captures, the CI jobs and the two measurements before asking for the landing word.
