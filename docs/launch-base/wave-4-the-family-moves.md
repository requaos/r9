# Wave LB-4: the family moves — 54 apps onto the common base, then `desktop.nix` (`D-17`, `D-18`, `D-19`)

* **Worktree / branch:** `../wt-lb4` / `feat/launch-base-family` (from `main` after `LB-2` and `LB-3` land)
* **Exclusive scope:** one configuration per series under `gates/nix/`, the boot stages of every driver that moves, the scripts each move retires, `nix/gates/**`, the alias lines of `flake.nix`, `.github/workflows/gates.yml` (the jobs' commands only), `aarch64/lib/config_virtcpu.toml`, `docs/r9-x64-gate-venues.md`.
* **Depends on:** `LB-2`, `LB-3` (and its Task 6 measurement).

## Hard rules
- **One gate moves at a time, each its own commit**: the job keeps its name, its marker and every check it makes today. A check that cannot survive the move is recorded and put to the owner before the commit.
- **A moved gate is green twice before the next moves**, and its wall clock is recorded against the number in `docs/r9-x64-gate-venues.md`.
- **Fresh root per boot** unless the gate is about persistence (`persistRoot`): a paqfs root was new on every boot, and the guests assume it (the suite driver's own note, `gates/aarch64/std-suite.expect:238-240`).
- **The root takes PCI slot 3.** A gate whose data disks sat at slots 3 and 4 moves them to 4 and 5, and its `#S/sdF0`/`sdF1` expectations move with them.
- **What stays off the base** (`D-18`): `boot-r9-legacy-9p-x64` (9P is its test). What joins it on paqfs by design: one gate for the installer medium.
- **A kernel byte** follows the owner's rules (README §4, rule 3). The only one expected is `virtcpu`'s `sd`.
- No AI attribution in commits. No push without the owner's word.

## Read first (context budget ~40k tokens)
1. `README.md` of this series; `wave-3-image-venue-launcher.md` (what a configuration and a venue can say).
2. The inventory: `target/gates/fossil-root-x64-2026-12-18/research-gate-inventory.md` (scratch; the table of all 54 apps — root method, kernel, disks, driver stages, CI job) — copy the rows of the series being moved into the commit message's evidence.
3. The series' own script and driver.

---

## The order

| Step | What moves | Apps | Notes |
|---|---|---|---|
| 1 | The x86_64 smoke | `boot-r9-smoke-x64`, `-smp1` (CI), `-avx2-tcg` (CI), `-release` (CI) | No hand conversion was made (`D-17`, amended): the three jobs stay red until this step moves the smoke. The chain leg becomes a second, terminal-mode configuration and moves in the same step; until the installer gate of step 7 exists it is the last small image on the paqfs initrd. **Done 2026-12-20 on the x86_64 host** (`fd465e58`, `a0b8abe0`, `9b9951ac`, `6e9962ad`, `ddbf476d`, fast-forwarded onto `main`): both legs run on Fossil roots — the chain leg too, not on the paqfs initrd this note expected — and the three jobs' cause is gone with the stash it overflowed. Wall clocks, capture parity and the checks that changed: `docs/r9-x64-gate-venues.md`, "LB-4 Step 1" |
| 2 | Single-guest series, aarch64 | `boot-r9`, `smoke`, `smoke-release`, `tier1`, `net-smoke`, `smp-stress`, `mem-pressure`, `std-a64`, `std-suite-a64` | each a configuration with its procedure as `boot.postBootCommands` |
| 3 | Single-guest series, x86_64 | `boot-r9-x64`, `tier1-x64`, `churn-x64`, `services-x64`, `smp-stress-x64`, `mem-pressure-x64`, `std-x64`, `std-suite-x64`, `large-memory-x64`, `net-smoke-x64` and its five venue variants, `net-soak-x64`, `stress-x64` | the venue variants become five venue values over one configuration (`nicbar`, `palloc_high_first`, the IOMMU, OVMF, `heapselftest`) |
| 4 | Data disks | `boot-r9-sd`, `-sd-x64`, `-sd-high-frames-x64`, `swap`, `swap-tier2`, `swap-x64`, `swap-tier2-x64`, `venti-scale-x64` | the disks on slots 4 and up; the suite-sized measurement of `LB-3` Task 6 is read first for `venti-scale` |
| 5 | Several guests | mesh ×8 on aarch64 (two-vm, stream, crl, rekey, three-vm ×2, discovery, vmnet), `mesh-two-vm-x64`, `mesh-discovery-x64`, `auth-x64`, `cpu-session-x64` | a configuration per node (`mesh.authority`, `mesh.join` exist); the launcher starts them in order over the venue's link (`stream`, `vde`, `vmnet`); the common file `gates/mesh/two-vm-l2-common.tcl` is the prelude's model |
| 6 | The cpu fixture | `boot-r9-cpu` | `virtcpu` gains `sd` (`aarch64/lib/config_virtcpu.toml:33`) — an aarch64 kernel config byte, so the owner's Darwin pass comes first |
| 7 | The installer medium | a new gate | the one configuration with `boot.root.method = "paqfs"` and `boot.initrd.profile = "install"`: `inst` runs to `r9-rebuild install --yes` and the guest reboots onto its Fossil root |
| 8 | The desktop | `boot-r9-desktop` | `desktop.nix`: plan 14-02's T6 and T8, the GL venue, the desktop's own evidence rules |

## What every move does
1. Writes the configuration: the package set the old manifest staged, the kernel profile, the boot service, the root, and the procedure as hooks. What the old driver typed after the prompt becomes `boot.postBootCommands`; what it typed interactively stays in its tail.
2. The driver loses its boot stages — `paqfs...`, the banner, the first prompt — and takes the prelude.
3. The script is retired when its last app has moved; the flake app becomes the alias line; the CI job's command does not change.
4. The evidence: both captures side by side (the retired script's last green and the configuration's second green), the wall clocks, and a list of any check that changed.

## Closing
- `docs/r9-x64-gate-venues.md` rewritten for the common base; `docs/r9-nix-options-reference.md` regenerated.
- The design documents of this area (`r9-rebuild-cmd-design.md`, `r9-nixcfg-rebuild-plan.md`) aligned to the code at the owner's word, against `LB-2`'s appendix.
- The count at the close: of the 54 apps, how many stand on the base, which two do not and why (`legacy-9p-x64`, the installer's paqfs medium), and which script files are gone.
- The requirement IDs are the owner's to assign; this series carries none.

## Verification (2× GREEN)
Every moved gate, twice, through its unchanged app name:
```sh
nix run .#<app> && nix run .#<app>
```
and at the close, the whole of `gates.yml` green on the commit, read from the run itself.
