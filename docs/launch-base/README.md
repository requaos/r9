# One Launch Base: every `boot-r9-*` gate as an r9 Nix configuration over a Fossil root, applied at boot by `r9-rebuild` (`LB-1` … `LB-4`)

* **Scope:**
  1. **The activation** (`LB-1`): a bootstrap named by the boot string runs `r9-rebuild install` on a root with no generation, then `exec`s `init`; `termrc`/`cpurc` start `r9-rebuild boot-activate` on every boot that finds a generation; `boot-activate` is the resident supervisor of `r9-rebuild-cmd-design.md` §5 (`/srv/r9-sup.ctl`) and runs three ordered sets of startup hooks declared in the configuration.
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
* `boot-activate` prints exactly one of `r9-system: ready gen-NNNN` and a `r9-system: FAIL` line: `FAIL <phase>/<name>` for the first failing hook, which stops the activation there unless it is declared `continueOnError`; `FAIL units: <why>` when a unit cannot start; `FAIL boot.bind: <why>` for a bind the generation needs. The bootstrap adds `r9-system: FAIL bootstrap: r9-rebuild install <config>` for an install that fails. The FAIL line is the activation's last: `boot-activate` exits non-zero and prints nothing after it. A kernel panic, `r9-system: FAIL` and a timeout are the prelude's three failures.
* A root with no `/cfg/r9` gets no bootstrap and prints nothing new: a paqfs gate stays byte-identical (the rule of `storage-root`'s S1C).

### The hooks (`LB-1`, D-15)
* Three ordered sets of rc text: `boot.preActivationCommands` (after the root is mounted and the generation is known), `system.activationScripts.<name>` (after the generation's binaries are bound and its `svc` files applied), `boot.postBootCommands` (after the units start). Order within a list is declaration order (modules append); the named scripts of `system.activationScripts` run in name order, the only order attrs have.
* Hooks are files in the generation (`gen-NNNN/hooks/<phase>/<name>`), enter the generation digest, and are run by `boot-activate` through `/bin/rc`. The `exec` argv ceiling does not reach them.
* Beside them: `boot.kernelProfile` (names the kernel package; consumed on the host by `LB-3`) and `boot.service` (`terminal` | `cpu`; today's `init=/<objtype>/init -c`).
* Every option exists on both sides of the parity gate, is projected into `normalizedSpec`, has its fixture, and has a real effect in `r9-rebuild` — the 100% rule of `nixcfg-coverage`.

### The bootstrap (`LB-1`, D-12)
* The boot string names it: `init=/rc/bin/r9-bootstrap -t|-c [-m] r9_config=<configuration>` (the words of `#e/init` replace the derived command entirely: `boot/src/lib.rs:283-296`).
* `/cfg/r9/current` absent and a configuration present: `r9-rebuild install --config <r9_config from the boot string, else /cfg/r9/configuration.nix> --yes`. Then `exec /<objtype>/init $*`, in every case. `r9-rebuild boot-activate &` (the resident supervisor) is `termrc`'s and `cpurc`'s line, run on a root that has `/cfg/r9/current`.
* The boot string is capped at 256 bytes and 32 pairs on both architectures (`x86_64/src/platform/q35/mb2.rs:130,139`, `aarch64/src/platform/virt/bootconf.rs`): it carries `bootargs`, `fossilbudget`, `init` and debug flags, nothing else.

### The root disk (`LB-3`, D-16)
* The base tree: `/<objtype>/init`, `/bin/rc` and `/rc/lib/rcmain`, `/bin/r9-rebuild`, `/bin/bind`, `/bin/cat`, `/bin/test`, `/lib/namespace`, `/adm/{users,timezone/local}`, the console fonts, `/rc/bin/{r9-bootstrap,cpurc,termrc}` — everything that must exist before the first activation.
* `/cfg/r9/configuration.nix`, `/cfg/r9/pkgs.idx`, `/cfg/r9/pkgs-store/<score>`; by default `gen-0001` realized on the host by `r9-rebuild install --root <stage> --yes`, so the first boot runs `boot-activate`.
* The initrd is the three-file `boot-fossil`. The root sits at PCI slot 3 (`#S/sdF0/data`); data disks take slots 4 and up.
* Packed by `mkfossil --verify`: the 9 permission bits, no owner, no symlinks. A fresh root per boot unless the configuration says persistent.

### The venue (`LB-3`)
* Host-side Nix only, never an r9 option (the Rust-mirror rule does not reach it): `accel`, `cpu`, `smp`, `memory`, `firmware` (`bios` | `uefi` | `virt`), `gpu` (`none` | `2d` | `gl` | `venus`), `display`, `network`, `disks`, `qemuArgs`, `require` (today's `R9_REQUIRE`).
* A single-guest plan may carry `domain = { enable = true; dom; user; uid; groups; clients = [ { role; name; user; uid; groups; } ]; }`: r9-vm mints the canonical mesh domain on the host (meshsetup create for the service account, the client invites, `driver-fixtures.sh stage`) and stages the protected-profile and publication fixtures into the node's image at `/mesh` (the image is rebuilt with them as `extraFiles` through `R9_VM_MESH_FIXTURES`); the node's activation reads `/mesh` for its certified services (the smoke-x64 cpu leg's certified `cpu serve`, seated as the service account with `cpusrv seat`).
* Today's `R9_*` environment overrides set the same fields, so CI matrices keep working. The `boot-r9-<series>` app names are one-line aliases; CI job names and pass markers do not change.

---

## 3. What the waves stand on (grounded 2026-12-18)

* 54 `boot-r9-*` apps: 51 boot the paqfs initrd, 3 a Fossil root; 44 scripts, 41 call `cargo xtask image`, 23 compose an ISO, 38 spawn an expect driver; none uses the configuration path.
* The configuration path is real: 392 leaf options on `main` after the landing of 2026-12-19 (257 on the baseline, `LB-1`'s six and Phase 20's 129 since), Nix == Rust by the parity gate, evaluated in the guest by `r9-rebuild`; one gate exercises it by hand (`nix/gates/r9pkgs-switch-r9.sh`: no flake app, no CI job).
* Against `r9-rebuild-cmd-design.md` §5–§7 the code has 25 items present, 12 partial and 31 absent. The largest: no resident supervisor, no `boot-activate`/`test`/`confirm`/`status`, no `bootstrap.rs`, no `agent.rs` (while `system.autoUpgrade.enable` already emits a unit that runs the absent `agent` subcommand), no boot unsealing.
* `init` runs `termrc`/`cpurc` once and then bare `rc` rounds (`init/src/lib.rs:189-201,231-242`). Its rc children are forked with `RFNOTEG` and share its name space, so a bind made in `termrc` is every later shell's; what no later shell sees is anything bound before `init`, because its `newns` makes a name space and an environment of their own. That is why the bootstrap only installs and `exec`s `init`, and why the activation runs from `termrc`/`cpurc`.
* A missing package blob is not an error today (`package_blob`, `r9-rebuild/src/generation.rs:1956-1976`).
* The x86_64 Fossil-root gate passes on the owner's KVM host on this baseline: KVM twice, TCG once, OVMF UEFI once (`target/gates/fossil-root-x64-2026-12-18/`).

---

## 4. Standing guardrails (all waves)

1. **RED → Implement → 2× GREEN.** A failing pin first, the change, green twice consecutively.
2. **`#![forbid(unsafe_code)]`** in every crate touched or created; zero new syscalls; zero `UNSAFE-AUDIT.md` entries outside `LB-2`'s named holds. **`LB-1` as built departs from it in one crate, for the owner to decide:** `r9-rebuild`'s library crate root was `#![forbid(unsafe_code)]` on `main` and is `#![deny(unsafe_code)]` on the branch, with two `#[allow(unsafe_code)]` forks in `activation.rs` — a hook that binds must change the name-space group every shell shares, and only `std::os::r9::fork` leaves a child in it (a `std::process::Command` child gets a copy). Every other crate `LB-1` touches stays `forbid`, with no `unsafe`.
3. **A kernel byte** follows the owner's rules: x86_64 — green CI is the check (CORR-02); aarch64 — the owner's quick pass on the Darwin venue. Every new boot gate runs `-smp 2`.
4. **No assertion is weakened.** A gate that moves keeps its job name, its marker and every check it makes today; a check that cannot survive the move is recorded and put to the owner.
5. **Measure before claiming.** Wall clock against `docs/r9-x64-gate-venues.md`'s numbers is recorded for every gate that moves; a claim about boot time on a suite-sized image waits for its measurement.
6. **Commit messages:** never an AI attribution line. Never `git push` without the owner's word. The design documents in `docs/` are the owner's. Where `r9-rebuild-cmd-design.md` disagrees with the code as built, **the owner decides each of the 22 points before `LB-2` starts** (`D-20`; the list is `wave-2-genesis-nvram-agent.md`'s appendix), and the document is brought into line with what was decided at the series' close.
7. **Not in this series:** the runtime-sized boot-module stash (`.planning/desktop-milestone/TRACKER.md`); a `plan9.ini` reader for real hardware (the launcher supplies the boot string under QEMU); the desktop's own work (plan 14-02's T5–T8, which lands on this base; planned from 2026-12-19 in `docs/r9-desktop-convergence-plan.md`, which takes this series' `r9Image` to the aarch64 host (D-26, taken the same day)); requirement IDs, which are the owner's to assign.

---

## 5. Corrections after `LB-1` was built (2026-12-19)

The text above is corrected in place. These are the places, and what the text of 2026-12-18 said.

1. **Who starts `boot-activate`** (scope 1, §2 "The bootstrap"): that the bootstrap starts it on every later boot. As built the bootstrap installs and `exec`s `init`; `termrc`/`cpurc` start `boot-activate`. `init`'s `newns` leaves behind everything bound before it, and the activation's binds must be every shell's.
2. **A bind made in a round's `rc`** (§3): that it never reaches a later shell. It does — `init`'s rc children share its name space. What is lost is what was bound before `init`.
3. **The named scripts' order** (§2 "The hooks"): "order within a set is declaration order". True of the two lists; `system.activationScripts` runs in name order, the only order attrs have. The switch gate's failing leg names its scripts `a-first`, `b-middle`, `c-last` for that reason — named `first`, `middle`, `last`, the last ran before the failing one (the x86_64 twin's second run).
4. **`r9-system: FAIL`'s forms** (§2): one was named; there are three in `boot-activate` and the bootstrap's own.
5. **The bootstrap's words** (§2): `[-c]` → `-t|-c [-m]`, with `r9_config=<configuration>`.
6. **Guardrail 2 in `r9-rebuild`** (§4): `forbid` → `deny` and two forks, put to the owner.
7. **As built, in the wave's tasks:** `post_srv_descriptor` is `std::os::r9::post_service`; `--config` defaults to `/cfg/r9/configuration.nix` for every command but `test`; `svc/namespace.extra` is applied through `init::newns::add` directly, with no include path added to `/lib/namespace`.
8. **The base tree does not carry the bootstrap, `termrc` or `cpurc` yet.** They are fixtures — `xtask/fixtures/root/build/<arch>/r9-bootstrap`, `xtask/fixtures/root/rc/launch-base/{termrc,cpurc}` — and the switch gates copy them into the stage they pack. `LB-3`'s image build is what puts them in the base tree.
9. **The hook gate is not a gate of its own.** Every boot of the switch gate runs a configuration whose three hooks each print a marker; the leg whose middle activation script fails is its boot 3, switched to at the end of boot 2.
10. **Outside the wave's scope, and each its own commit:** two fixes in `fossil` that a Fossil root with a shell on it needs — an all-zero block is a hole, and a removed file stays removed when its directory is read again.
11. **After its FAIL line `boot-activate` prints nothing** (§2, as built on the gate's evidence): its first complete run showed the program's exit line after the FAIL line; a stopped activation now exits non-zero and silent.
12. **The option count (§3)**: "257 leaf options (263 after `LB-1`)" was read on the baseline; by the landing `main` carried Phase 20's options too, and the regenerated reference reads 392 — upstream's 386 and the wave's six. The options commit met upstream's fixtures in the parity tool's two lists at its second rebase; both sides are kept.
