# Legacy v1: boot revival and the first interactive r9 shell

> **Status:** Complete historical milestone; later architecture superseded parts of the Harvey supply chain.
> **Planning and execution:** 2026-10-30 to 2026-11-04.
> **Milestone boundary:** v1.0 Boot Revival, closed 2026-11-04; 19/19 requirements, with documented verification overrides.
> **Verified against:** legacy milestone archive and the closing verification at `68c49ebcc`, not current behavior.

## Driving plan and event boundary

The first milestone revived a dormant Harvey build while creating a Rust kernel that could run a small, donor-built Plan 9 userland. The work joined five executed feature tracks: reproducible 9k amd64 builds, a pinned 9front aarch64 toolchain and libc, QEMU `virt` platform bring-up, measured userspace exec/ABI, and one-command shell integration. Phase identifiers are retained only as record locators; this event is ordered by its landing and verification dates.

The milestone archive records 38 plans and 91 tasks. Its closeout was an **override closeout**: some earlier verification files were stale after shared files changed, but the final shell and hosted-CI integration evidence was green. That is different from claiming every earlier report remained current at milestone close.

## Execution and actual outcome

- Restored all three 9k amd64 kernels and populated `/amd64/bin` from one `nix run .#build`; added `KERNDATE` pinning and a negative control for reproducibility.
- Vendored the 9front `7a`/`7c`/`7l` toolchain and aarch64 libc, froze the syscall ABI, and executed a 16-binary subset on the donor kernel before r9 had its own userspace path.
- Brought up r9 on QEMU `virt`: platform discovery, GICv2, timer, PL011 interrupts, PAQFS initrd, demand-paged exec, SVC dispatch, preemption, `rfork`, await/exit, and notes.
- Measured the real boot chain's syscall footprint rather than guessing it, then implemented namespace, mount, pipe, environment, console, and 9P client behavior until Harvey's `boot(8)` → `init` → `rc` reached an interactive `% ` prompt.
- Made r9 a pinned flake input of Harvey. `nix run .#boot-r9` and `nix run .#boot-r9-smoke` composed the kernel and userland without sibling-checkout glue.
- Closed with a live user-accepted prompt, clean-checkout runs on Darwin and Linux, and hosted GitHub Actions run `41825728636` green at `68c49ebcc`.

Representative integration anchors are r9 `9549cee` and `cbbc8e4`, and Harvey `dc8299575`, `ffb7df8fa`, and `d758c2071`. The final verifier explicitly notes that the flake pin was older than r9 HEAD and that later allocator work was proven by r9-local gates, not silently included in the pinned integration.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Donor/oracle tests, reproducible build checks, unsafe audit, and r9 host suites | Not all later r9 HEAD changes were in the pinned kernel. |
| QEMU aarch64 | Three consecutive donor subset runs, r9 boot profiles, interactive shell smoke, DEL and exit/restart | Initial evidence used TCG and HVF as recorded; it is not physical evidence. |
| QEMU x86_64 | Hosted x86_64-linux clean-checkout CI | The first CI attempt failed because a fresh namespace lacked `/bin/rc`; `d758c2071` fixed it and the rerun passed. |
| Minimega | A legacy `9k10cpu.elf` banner harness was demonstrated under TCG | This was not the later native r9 `cc` experiment matrix. |
| Physical | None claimed | No board validation. |
| Human/venue | Owner accepted the live prompt on 2026-11-04 | Earlier verification staleness was overridden using final integration evidence, not hidden. |

The retrospective also records real defects caught by the gates: trap-return register clobbering, demand-read clamp errors, a kernel-stack overflow, QuickFit tail bugs, scheduler wake deadlock, and non-interactive stdin starvation. These were fixed rather than reclassified as expected behavior.

## Deferrals and superseding decisions

- The flake pin deliberately remained behind r9 HEAD; advancing it required fresh hosted evidence. The v3.0 harness later reversed ownership so **r9**, not Harvey, owned the composed gates.
- The initial system depended on Harvey C userland and a small measured syscall set. Later `libstd_r9`, native ELF64, Track P, and Harvey retirement replaced that integration model.
- The milestone did not provide SMP, a general Rust standard library, distributed mesh identity, persistent storage, or native self-hosting.

## Current documentation

- [Architecture overview](../../architecture/overview.md)
- [PAQFS and early boot](../../storage/paqfs-and-boot.md)
- [Development with Nix](../../development/nix.md)
- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Legacy milestone summary](../../../.planning/legacy/MILESTONES.md)
- [Legacy retrospective](../../../.planning/legacy/RETROSPECTIVE.md)
- [Shell integration execution summary](../../../.planning/legacy/milestones/v1.0-phases/05-shell-boot-one-command-integration/05-13-SUMMARY.md)
- [Closing verification ledger](../../../.planning/legacy/milestones/v1.0-phases/05-shell-boot-one-command-integration/05-VERIFICATION.md)
- [Legacy roadmap](../../../.planning/legacy/ROADMAP.md)
- [v3.0 handoff explaining the legacy checkpoint](../../../.planning/HANDOFF.md)
