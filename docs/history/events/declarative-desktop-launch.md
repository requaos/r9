# Declarative desktop: launch base, packages, installer, and two-architecture convergence

> **Status:** Partial; the common launch/image path and desktop convergence landed, but not every gate family, acceptance row, or current requirement is closed.
> **Planning:** 2026-12-15 to 2026-12-19; execution 2026-12-15 to 2026-12-21, with installer evidence through 2026-12-23.
> **Milestone boundary:** launch-base activation, image/launcher, package store, desktop convergence, and first-boot installer.
> **Verified against:** the q35 desktop and Venus closing summary, `a762a18f`, `68a39824`, and the installer acceptance ledger.

## Driving plan and event boundary

The declarative work replaced bespoke paqfs gate assembly with one configuration-driven base: `r9-rebuild` activation and supervisor hooks, `r9Image` root construction, `r9-vm` venue launch, signed package realization, and a desktop that could switch generations without restarting rio. Two hosts split the x86_64 GL/desktop work and aarch64 content/image work, then converged on the same configuration and evidence rules.

## Execution and actual outcome

- Added bootstrap installation, `boot-activate`, resident supervision, ordered pre/activation/post hooks, switch/test/confirm/status/rollback, and launch-base switch gates on both architectures.
- Added `r9Image`: base tree, signed `pkgs.idx`, package blobs, source trees, and `/cfg/r9`, with missing blobs failing the build rather than the boot. `r9-vm` added venue descriptions, driver prelude, and capture parity.
- Mirrored the desktop package set and base tree, published fonts/Nerd Fonts/wallpapers, and moved plumber/cpusrv/crlsync under the supervisor while keeping rio session-owned.
- Converged `boot-r9-desktop` on `r9-vm` for both architectures and retired the old paqfs desktop path. `desktop-a64` passed twice on clean `a762a18f`; earlier `desktop-x64` passed twice at each of 1024×768 and 1920×1080. Post-convergence x86_64 re-verification and some shared desktop evidence-rule checks remained open.
- Delivered the Venus triangle in a rio window: x86_64 gate passed twice on KVM in each mode plus TCG, and the release aarch64 gate passed twice on HVF. The one-line release readback allocation fix landed at `68a39824`.
- Moved 38 of 61 `boot-r9-*` attrs to `r9-vm`; other apps stayed legacy for named paqfs/supply/multi-guest blockers. The options reference reached 395 leaves at that tree.
- Built full and tiny installer images and proved first-stage non-destructive installation on QEMU: `inst` produced `gen-0001` and `BOOT1-INSTALL-OK`. The second target boot was not completed, and most composed and bare-metal acceptance rows remained pending.

The launch-base record itself was corrected after implementation: bootstrap installs then execs init, while termrc/cpurc start `boot-activate`; named activation scripts run in name order; failure output has three forms; and the base tree gained the actual launch fixtures only when the launcher image-build work landed. These corrections are preserved rather than replacing the original plan silently.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | nixcfg parity, package/catalog checks, image builds, installer host suites and dry-run composition | Host dry-run is not guest or hardware acceptance. |
| QEMU aarch64 | Launch-base switch, desktop convergence, Venus 3D release, supervised live switch/rollback | GL/Venus desktop override stalled on a later live-switch leg; unattended Cocoa capture was constrained. |
| QEMU x86_64 | desktop-x64 at both resolutions, Venus 3D window, launch-base gates, installer stage 1 | Post-convergence re-verification and several shared desktop evidence-rule/input/live legs were not run. Installer stage 2 was not completed. |
| Minimega | None | Desktop QEMU is not a minimega fleet run. |
| Physical | None | Pi 4B installer, enrolled client, and all bare-metal rows are hardware-pending. |
| Integration | `a762a18f`, `68a39824`, `9e715b19`, and the q35 desktop and Venus closing summary | The current requirements checkbox for the Venus 3D window still says pending, conflicting with the event-specific execution summary; see below. |

The event-specific q35 desktop and Venus summary records the Venus 3D window complete on both architectures, whereas the broad current requirements ledger row still says pending because the pinned stock QEMU lacked `virtio-gpu-gl-pci`. The historical event should preserve the stronger execution evidence and the conflict, not erase either. Current status also needs the post-convergence and venue limits rather than a blanket “3D complete” claim.

## Deferrals and superseding decisions

- The final launcher migration did not move every gate: mem-pressure paqfs supply, some services/tier/std-suite cases, and multi-guest orchestration remained documented blockers. Manual-only desktop gates were not silently added to CI.
- Composed and bare-metal installer acceptance rows are not all complete. Only host evidence, image builds, and the partial composed first stage are claimed. No physical Pi or enrolled-client run exists.
- `r9-rebuild switch --config` hit a pre-existing devmnt contention problem in the appearance work; prebuilt generations plus `rollback --to` were used without weakening appearance assertions.
- The old paqfs desktop was retired at desktop convergence, but PAQFS remains the early-boot/install medium and a documented exception for some gates.
- The current Venus 3D requirement conflict and post-convergence x86_64 re-verification must remain visible in any status summary.

## Current documentation

- [r9-nixcfg modules](../../configuration/nixcfg.md)
- [r9-rebuild](../../configuration/r9-rebuild.md)
- [Packages, installation, and recovery](../../configuration/packages-and-installation.md)
- [Rio appearance and window ornamentation](../../desktop/rio-appearance.md)
- [Desktop applications and r9term](../../desktop/applications-and-terminal.md)
- [Installer acceptance](../../installer/acceptance.md)

## Original records

- [Launch-base plan and as-built corrections](../../launch-base/README.md)
- [Desktop convergence plan and evidence log](../../r9-desktop-convergence-plan.md)
- [q35 desktop and Venus closing summary](../../../.planning/phases/14-guide-phase-7-graphics/14-02-SUMMARY.md)
- [Package integration plan](../../r9pkgs/wave-3-integration-gate.md)
- [nixcfg coverage plan](../../nixcfg-coverage/wave-3-docs-and-gate.md)
- [Installer acceptance and negative matrix](../../installer/acceptance.md)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
