# Harvey retirement: native userland and in-repo cutover

> **Status:** Complete in-repo retirement; external GitHub archival remains an owner action. This is not a claim that every Harvey executable was rewritten in Rust.
> **Planning:** 2026-11-29 to 2026-12-12; execution 2026-12-01 to 2026-12-14.
> **Milestone boundary:** kernel-device parity, base CLI, complex userland replacement, and final in-repo retirement.
> **Verified against:** `5ec783d0`, `5b2de77e`, `17ecedd1`, and `tools/retire-check --strict` 5/5 PASS.

## Driving plan and event boundary

The Harvey retirement replaced the Harvey-dependent image surface while retaining only the explicitly named bootstrap C supply. It covered three work areas: kernel-device parity, base CLI, and complex userland/manifest swaps. The final retirement removed the Harvey flake input and vendor tree, moved required bootstrap artifacts in-repo, and verified that composed gates no longer needed an external checkout.

The scope distinction is important: the full source audit found 537 buildable Harvey executables and many unported programs. Retirement means the staged root images and devtab no longer depend on Harvey, not that all 537 programs received Rust replacements.

## Execution and actual outcome

- Audited and closed required kernel-device behavior for `#c`, `#d`, `#e`, `#s`, `#|`, `#p`, and `#I`, recording intentional differences and deferred surfaces rather than claiming blanket parity.
- Replaced `cat`, `echo`, `ls`, `bind`, `mount`, and `rc` in all 14 manifests: 70 tool entries, every one `source = "rust"`. The Rust rc runs the unmodified `/rc/lib/rcmain`; the owner's golden q35/drawterm/rio gate passed on 2026-12-13.
- Added coreutils, ramfs, paqfs, rio, sam, upas and other native program families, then landed the manifest swaps at `5ec783d0`. The staged scanner reports zero `HARVEY_REMAINING` entries outside `CARRIED_BOOTSTRAP`.
- Vendored the carried Plan 9 C compilers/assembler/linker and classic APE under `sys/bootstrap/` (`e96f4be2`), keeping the two C runtimes separate and declining a Rust rewrite of `6c`/`6a`/`6l`.
- Removed the Harvey tree contract from composed gates (`c140e8b0`), resolved bootstrap locally (`db9bb523`), removed `inputs.harvey` (`5b2de77e`), and removed `vendor/harvey/` with the retirement banner (`17ecedd1`).
- `tools/retire-check --strict` passed all five in-repo checks: safe-Rust devtab, no non-bootstrap Harvey binary, bootstrap/APEX operation without an external tree, Harvey-free composed gates, and in-repo removal/banner.

One kernel exception in the base CLI was the devmnt tag wrap at `0x7fff`, which prevented the 640-fork sweep from entering callback-tag space. Here-document streaming in `-c`/eval/interactive text and authenticated `mount`/`rfork m` remained recorded limits, not hidden by the 70-entry audit.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Device parity suites, manifest/reference comparisons, `retire-check` 5/5, native program tests | Full source inventory still contains unported programs; they are simply not staged as required Harvey dependencies. |
| QEMU aarch64 | Base CLI smoke/std/suite/swap, native desktop and image checks | Some venue shims were needed under host load. |
| QEMU x86_64 | Owner's golden q35/drawterm/rio gate passed; composed gates became Harvey-free | Several individual x86_64 smoke/std/tier/services legs were pending at their landings. |
| Minimega | None | Retirement does not prove the permission or experiment matrix. |
| Physical | None | No hardware image or installer validation. |
| External | In-repo Harvey removal and banner complete | `requaos/harvey` read-only archival on GitHub remains an external owner action. |

The full source inventory is evidence of scope, not a contradiction to the staged scanner. It classified 404 programs as needing a port at audit time. The retirement goal was to remove Harvey from the root image and build/composition path, not to port every game, daemon, and document tool.

## Deferrals and superseding decisions

- The external GitHub archive remains the only open item. In-repo removal is complete and should not be repeated as pending.
- Native self-hosting was tracked independently of Harvey retirement: the carried bootstrap could retire before native `rustc`/Clang completed. The self-hosting event later closed all six native self-hosting requirements on aarch64.
- The p9sk1/Harvey authentication supply was superseded by mesh domain authority. Legacy `a.out` remains a compatibility format, while native Rust programs use static ELF64.
- The post-retirement audit followed immediately to prune dead code and stale comments; it did not certify every remaining userland behavior.

## Current documentation

- [Native Rust standard library](../../architecture/native-std.md)
- [Harvey supply and retirement record](../../harvey-supply.md)
- [Security and safety boundary](../../architecture/security.md)
- [Decision record](../../reference/decisions.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Kernel-device parity inventory](../../../.planning/phases/10-stage-p1-track-p-kernel-devices/10-PARITY-INVENTORY.md)
- [Base CLI execution summary](../../../.planning/phases/11-stage-p2-track-p-base-cli/11-PHASE-SUMMARY.md)
- [Base CLI owner review stop](../../../.planning/phases/11-stage-p2-track-p-base-cli/11-OWNER-STOP.md)
- [Staged-binary inventory](../../../.planning/phases/12-stage-p3-track-p-complex-userland/12-HARVEY-INVENTORY.md)
- [Full source inventory](../../../.planning/phases/12-stage-p3-track-p-complex-userland/12-FULL-HARVEY-USERLAND-INVENTORY.md)
- [Retire-check contract](../../../tools/retire-check/README.md)
- [Current requirement traceability](../../../.planning/REQUIREMENTS.md)
