# One Launch Base: every `boot-r9-*` gate as an r9 Nix configuration over a Fossil root, applied at boot by `r9-rebuild` (`LB-1` … `LB-4`)

* **Scope:**
  1. **The activation** (`LB-1`): a bootstrap named by the boot string runs `r9-rebuild install` on a root with no generation and `r9-rebuild boot-activate` on every later boot, then `exec`s `init`; `boot-activate` is the resident supervisor of `r9-rebuild-cmd-design.md` §5 (`/srv/r9-sup.ctl`) and runs three ordered sets of startup hooks declared in the configuration.
  2. **The rest of that design's §5–§7** (`LB-2`): the `r9nvram` unsealing at boot, `install`'s key genesis (`bootstrap.rs`), the fleet pull agent (`agent.rs`), `test`/`confirm`/`status`/`unlock-ca`.
  3. **The image and the launcher** (`LB-3`): a root disk built from a configuration (`r9Image`), a host-side venue description, one launcher (`r9-vm`), one driver prelude.
  4. **The family moves** (`LB-4`): the 54 `boot-r9-*` apps, each a configuration on the common base, the job names and markers unchanged.
* **Baseline:** `main` `b441c9fd` (2026-12-18). **Decisions:** the owner's D-11 … D-24 of 2026-12-18, recorded in `.planning/phases/14-guide-phase-7-graphics/14-02-PLAN.md`, "The third direction".
* **Isolation guarantee:** `LB-1` and `LB-3` change **zero kernel bytes**. `LB-2` changes them at the two places it names (`/dev/platformseed`, and the lease for `/n/dom/…` if that is the kernel's to give) and `LB-4` once (`virtcpu`'s `sd`) — each in this series by the owner's word, each under the owner's kernel rules.

---

## 1. Wave & execution map

```text
LB-1 (serial first — the activation, the supervisor, the hooks)
  └─ wave-1-activation-supervisor-hooks.md
        │
        ├──────────────────────────────────────┬──────────────────────────────┐
        ▼                                      ▼                              │
LB-2 (§5–§7's remainder)                 LB-3 (image, venue, launcher)         │
  └─ wave-2-genesis-nvram-agent.md         └─ wave-3-image-venue-launcher.md   │
        │                                      │                              │
        └──────────────────┬───────────────────┘                              │
                           ▼                                                  │
LB-4 (the family moves, then desktop.nix)  ◄──────────────────────────────────┘
  └─ wave-4-the-family-moves.md
```

### Exclusive file ownership per wave

| ID | Plan file | Worktree / branch | Exclusive file scope | Depends on |
|---|---|---|---|---|
| **LB-1** | `wave-1-activation-supervisor-hooks.md` | `../wt-lb1` / `feat/launch-base-activation` | `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,supervisor,generation}.rs` and `tests/`, `sys/src/lib/r9-nixcfg/src/**`, `nix/modules/r9/*.nix`, `tools/nixcfg-parity/**`, `gates/nixcfg/**`, `docs/r9-nix-options-reference.md`, the bootstrap and its fixtures, `nix/gates/r9pkgs-switch-r9*.sh`, `gates/{aarch64,x86_64}/r9pkgs-switch-r9.expect` | `main` |
| **LB-2** | `wave-2-genesis-nvram-agent.md` | `../wt-lb2` / `feat/launch-base-genesis` | `r9-rebuild/src/{lib,nvram}.rs`, the new `r9-rebuild/src/{bootstrap,agent}.rs` and their tests, `examples/factotum/**` (ctl grammars only), `examples/inst/**` (the `install` call), `/rc/bin/{cpurc,termrc}` fixtures | LB-1 |
| **LB-3** | `wave-3-image-venue-launcher.md` | `../wt-lb3` / `feat/launch-base-launcher` | `nix/launch/**`, the `r9-vm` and alias apps of `flake.nix`, `nix/gates/{fossil-root-r9,fossil-root-r9-x64}.sh` (retired), the prelude, `gates/nix/` configurations, `xtask/src/pkgstore.rs` (closure publish), `.github/workflows/gates.yml` (new jobs only) | LB-1 |
| **LB-4** | `wave-4-the-family-moves.md` | `../wt-lb4` / `feat/launch-base-family` | one configuration per series under `gates/nix/`, the drivers' boot stages, the scripts each move retires, `aarch64/lib/config_virtcpu.toml`, `docs/r9-x64-gate-venues.md` | LB-2, LB-3 |

`LB-2` and `LB-3` share no file and run in parallel. `LB-2` takes `r9-rebuild/src/lib.rs` back from `LB-1` only after `LB-1` lands.

---

## 2. Locked cross-wave contracts

### The activation's lines (the driver prelude's contract, `LB-1`)
* `boot(8)` prints what it prints today (`fossil...`, `version...`).
* Each hook prints one line when it ends: `r9-hook <phase>/<name> ok` or `r9-hook <phase>/<name> FAIL <status>`.
* `boot-activate` prints exactly one of `r9-system: ready gen-NNNN` and `r9-system: FAIL <phase>/<name>`; the first failing hook stops the activation there unless it is declared `continueOnError`. A kernel panic, `r9-system: FAIL` and a timeout are the prelude's three failures.
* A root with no `/cfg/r9` gets no bootstrap and prints nothing new: a paqfs gate stays byte-identical (the rule of `storage-root`'s S1C).

### The hooks (`LB-1`, D-15)
* Three ordered sets of rc text: `boot.preActivationCommands` (after the root is mounted and the generation is known), `system.activationScripts.<name>` (after the generation's binaries are bound and its `svc` files applied), `boot.postBootCommands` (after the units start). Order within a set is declaration order; modules append.
* Hooks are files in the generation (`gen-NNNN/hooks/<phase>/<name>`), enter the generation digest, and are run by `boot-activate` through `/bin/rc`. The `exec` argv ceiling does not reach them.
* Beside them: `boot.kernelProfile` (names the kernel package; consumed on the host by `LB-3`) and `boot.service` (`terminal` | `cpu`; today's `init=/<objtype>/init -c`).
* Every option exists on both sides of the parity gate, is projected into `normalizedSpec`, has its fixture, and has a real effect in `r9-rebuild` — the 100% rule of `nixcfg-coverage`.

### The bootstrap (`LB-1`, D-12)
* The boot string names it: `init=/rc/bin/r9-bootstrap [-c]` (the words of `#e/init` replace the derived command entirely: `boot/src/lib.rs:283-296`).
* `/cfg/r9/current` absent and a configuration present: `r9-rebuild install --config <r9_config from the boot string, else /cfg/r9/configuration.nix> --yes`. Otherwise: `r9-rebuild boot-activate &` (the resident supervisor). Then `exec /<objtype>/init $*`.
* The boot string is capped at 256 bytes and 32 pairs on both architectures (`x86_64/src/platform/q35/mb2.rs:130,139`, `aarch64/src/platform/virt/bootconf.rs`): it carries `bootargs`, `fossilbudget`, `init` and debug flags, nothing else.

### The root disk (`LB-3`, D-16)
* The base tree: `/<objtype>/init`, `/bin/rc` and `/rc/lib/rcmain`, `/bin/r9-rebuild`, `/bin/bind`, `/bin/cat`, `/bin/test`, `/lib/namespace`, `/adm/{users,timezone/local}`, the console fonts, `/rc/bin/{r9-bootstrap,cpurc,termrc}` — everything that must exist before the first activation.
* `/cfg/r9/configuration.nix`, `/cfg/r9/pkgs.idx`, `/cfg/r9/pkgs-store/<score>`; by default `gen-0001` realized on the host by `r9-rebuild install --root <stage> --yes`, so the first boot runs `boot-activate`.
* The initrd is the three-file `boot-fossil`. The root sits at PCI slot 3 (`#S/sdF0/data`); data disks take slots 4 and up.
* Packed by `mkfossil --verify`: the 9 permission bits, no owner, no symlinks. A fresh root per boot unless the configuration says persistent.

### The venue (`LB-3`)
* Host-side Nix only, never an r9 option (the Rust-mirror rule does not reach it): `accel`, `cpu`, `smp`, `memory`, `firmware` (`bios` | `uefi` | `virt`), `gpu` (`none` | `2d` | `gl` | `venus`), `display`, `network`, `disks`, `qemuArgs`, `require` (today's `R9_REQUIRE`).
* Today's `R9_*` environment overrides set the same fields, so CI matrices keep working. The `boot-r9-<series>` app names are one-line aliases; CI job names and pass markers do not change.

---

## 3. What the waves stand on (grounded 2026-12-18)

* 54 `boot-r9-*` apps: 51 boot the paqfs initrd, 3 a Fossil root; 44 scripts, 41 call `cargo xtask image`, 23 compose an ISO, 38 spawn an expect driver; none uses the configuration path.
* The configuration path is real: 257 leaf options, Nix == Rust by the parity gate, evaluated in the guest by `r9-rebuild`; one gate exercises it by hand (`nix/gates/r9pkgs-switch-r9.sh`: no flake app, no CI job).
* Against `r9-rebuild-cmd-design.md` §5–§7 the code has 25 items present, 12 partial and 31 absent. The largest: no resident supervisor, no `boot-activate`/`test`/`confirm`/`status`, no `bootstrap.rs`, no `agent.rs` (while `system.autoUpgrade.enable` already emits a unit that runs the absent `agent` subcommand), no boot unsealing.
* `init` runs `termrc`/`cpurc` once and then bare `rc` rounds (`init/src/lib.rs:189-201,231-242`), so a `/bin` bind made in a round's `rc` never reaches a later shell — the reason the bootstrap `exec`s `init`.
* A missing package blob is not an error today (`package_blob`, `r9-rebuild/src/generation.rs:1956-1976`).
* The x86_64 Fossil-root gate passes on the owner's KVM host on this baseline: KVM twice, TCG once, OVMF UEFI once (`target/gates/fossil-root-x64-2026-12-18/`).

---

## 4. Standing guardrails (all waves)

1. **RED → Implement → 2× GREEN.** A failing pin first, the change, green twice consecutively.
2. **`#![forbid(unsafe_code)]`** in every crate touched or created; zero new syscalls; zero `UNSAFE-AUDIT.md` entries outside `LB-2`'s named holds.
3. **A kernel byte** follows the owner's rules: x86_64 — green CI is the check (CORR-02); aarch64 — the owner's quick pass on the Darwin venue. Every new boot gate runs `-smp 2`.
4. **No assertion is weakened.** A gate that moves keeps its job name, its marker and every check it makes today; a check that cannot survive the move is recorded and put to the owner.
5. **Measure before claiming.** Wall clock against `docs/r9-x64-gate-venues.md`'s numbers is recorded for every gate that moves; a claim about boot time on a suite-sized image waits for its measurement.
6. **Commit messages:** never an AI attribution line. Never `git push` without the owner's word. The design documents in `docs/` are the owner's. Where `r9-rebuild-cmd-design.md` disagrees with the code as built, **the owner decides each of the 22 points before `LB-2` starts** (`D-20`; the list is `wave-2-genesis-nvram-agent.md`'s appendix), and the document is brought into line with what was decided at the series' close.
7. **Not in this series:** the runtime-sized boot-module stash (`.planning/desktop-milestone/TRACKER.md`); a `plan9.ini` reader for real hardware (the launcher supplies the boot string under QEMU); the desktop's own work (plan 14-02's T5–T8, which lands on this base); requirement IDs, which are the owner's to assign.
