# Legacy v2.1: x86_64 system, authentication, drawterm, and arm64 parity

> **Status:** Complete historical system event with named owner-accepted deferrals.
> **Planning and execution:** 2026-11-06 to 2026-11-22.
> **Milestone boundary:** legacy v2.1 x86_64 pivot and kernel flush-out, followed by the `legacy-final` checkpoint.
> **Verified against:** r9 `e6e5220`, Harvey `f7bd7c156`, and the phase-specific verification ledgers.

## Driving plan and event boundary

The x86_64 pivot turned the working aarch64 proof into a full traditional Plan 9 environment. It proceeded from platform and ABI bring-up through userspace tiers, networking, kernel hardening, an in-guest p9sk1 domain, CPU service and drawterm/rio, then backfilled arm64 to the same generation. Parallel tracks are shown by their actual landing dates, not by phase number.

The legacy roadmap records completion of x86_64 platform work on 2026-11-07, amd64 userspace on 2026-11-09, tiers on 2026-11-10, host networking on 2026-11-12, flush-out on 2026-11-13, auth on 2026-11-14, desktop on 2026-11-17, and arm64 parity on 2026-11-22.

## Execution and actual outcome

- Added q35 multiboot, ACPI/APIC/HPET, PCI/ECAM, virtio-net, and reproducible ISO/KVM gates.
- Froze the amd64 Ureg/TrapFrame ABI, implemented SYSCALL/SYSRET and a.out exec, and reached the interactive shell with Harvey's real boot chain.
- Staged services, GUI, long-tail programs, fonts and profiles; captured donor syscall traces for rio, acme, and sam before growing the kernel.
- Made host networking an explicit `slirp|tap|vmnet` choice and ran the real tap/bridge soak, closing the verdict deferred from the core-network event.
- Closed the network and lifecycle review backlog under real load: FIN/teardown, wakeups, multicast, aliasing, OOM leaks, union create, and the CR-07 reset class, with regression pins and recorded dispositions.
- Built a hash-paired demo p9sk1 domain, entropy and devcap, keyfs/authsrv, secstore, and loopback probes before drawterm.
- Delivered `cpu -R`, encrypted drawterm, in-session-only rio and plumber, clean-checkout full-chain smoke, and a human-accepted Linux graphical desktop at r9 `0921a1bc`.
- Rebased arm64 to the same syscall, CPU, cap/SSL, and bootconf behavior at r9 `e6e5220`, with host tests and live HVF smoke/cpu gates.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | ABI/layout pins, device semantics, regression suites, and arm64 host battery | Some recursion-cap and venue-specific pins remained open. |
| QEMU x86_64 | KVM and TCG shell, tiers, network, auth, CPU, drawterm, and clean-checkout full chain | Linux graphical acceptance was human-signed; it was not a generic automated GUI proof on every venue. |
| QEMU aarch64 | HVF smoke and CPU at the final pin, plus earlier full N series at earlier pins | The final full HVF series was owner-deferred to SMP work. |
| Minimega | Legacy harnesses only | No unified native `cc` matrix. |
| Physical | Tap/bridge host networking was real L2 evidence | No bare-metal r9 board boot was claimed. |
| Human/venue | Linux rio screenshot accepted 2026-11-16 | Darwin graphical and Darwin `-G` legs were explicitly deferred with reopeners. |

The final arm64 verification passed 11 truths directly and two by owner override: the final full HVF N-series and the shebang recursion-cap pin. It also recorded stale requirement/prose mismatches instead of silently correcting history. Earlier full N series were green at earlier pins, but they were not represented as a final-pin run.

## Deferrals and superseding decisions

- The final arm64 confidence pass replaced the full series by owner decision; the owed counts were smoke 1,753, net-smoke 36, tier-1 10, and cpu 36.
- The shebang recursion cap had no host or live test. This was accepted, not closed by assertion.
- The legacy checkpoint froze the traditional Plan 9 state at r9 `116bcc2` and Harvey `bd7a6982a` (`legacy-final`). v3.0 subsequently made Harvey a read-only supply and ultimately retired it in-repo; the p9sk1 authority model was later replaced by mesh domain authority.
- The v3.0 rescope retired software cryptographic memory and the old crypto `rfork` flags. Those were design history, not features delivered by this event.

## Current documentation

- [Architecture overview](../../architecture/overview.md)
- [Networking and services](../../architecture/networking.md)
- [Desktop applications and r9term](../../desktop/applications-and-terminal.md)
- [Security and safety boundary](../../architecture/security.md)
- [Decision record](../../reference/decisions.md)

## Original records

- [Legacy roadmap](../../../.planning/legacy/ROADMAP.md)
- [x86_64 platform verification](../../../.planning/legacy/phases/13-r9-x86-64-platform-bring-up/13-VERIFICATION.md)
- [amd64 userspace verification](../../../.planning/legacy/phases/14-harvey-amd64-userspace-on-r9/14-VERIFICATION.md)
- [Host-network verification](../../../.planning/legacy/phases/16-host-net-modes-networking-exit-gate/16-VERIFICATION.md)
- [Kernel flush-out verification](../../../.planning/legacy/phases/17-r9-kernel-flush-out/17-VERIFICATION.md)
- [Auth-domain verification](../../../.planning/legacy/phases/18-in-guest-p9sk1-auth-domain/18-VERIFICATION.md)
- [CPU/drawterm/rio verification](../../../.planning/legacy/phases/19-cpu-service-drawterm-rio-desktop/19-VERIFICATION.md)
- [arm64 parity verification](../../../.planning/legacy/phases/20-arm64-catch-up-to-v2-1-parity/20-VERIFICATION.md)
- [Legacy handoff and `legacy-final` checkpoint](../../../.planning/HANDOFF.md)
