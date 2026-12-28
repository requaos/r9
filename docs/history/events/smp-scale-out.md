# SMP scale-out: accounting and multi-CPU evidence, with an open eight-way stall

> **Status:** Partial; useful accounting and 4/8-CPU evidence landed, but the deferred scale-out verification and clean eight-way soak remain open.
> **Planning and execution:** 2026-12-04 to 2026-12-12.
> **Milestone boundary:** deferred SMP scale-out verification, not a completed milestone.
> **Verified against:** the per-CPU accounting and 4/8-CPU report, the x86_64 scale-out and stall review, and the current pending requirements-ledger rows.

## Driving plan and event boundary

Early SMP deliberately stopped at two CPUs. The follow-up had four jobs: boot and schedule beyond two CPUs, finish the long arm64 HVF series, re-home and close legacy defect-ledger entries, and make `#c/sysstat` report real load, idle, and interrupt time after measuring its cost. This event is partial because those goals did not all close.

## Execution and actual outcome

- Audited fixed two-CPU assumptions. Per-CPU tables were generally sized for 64, while aarch64 secondary stacks covered exactly eight CPUs. A committed two-node DTB was the practical gate blocker, so the smoke gate learned `R9_DTB_SRC` for a QEMU-generated DTB.
- Implemented per-CPU fixed-point load, idle-cycle, and interrupt-cycle accounting with cache-line-aligned relaxed counters and no tick-time lock. `#c/sysstat` retained Plan 9's ten-field, 121-byte-per-CPU format and reset behavior.
- Measured cost on aarch64 HVF: the isolated `nsec` median moved +15 ns (1.5%), inside the before-run spread; other changes were within venue noise. This was a benchmark, not a universal overhead guarantee.
- Booted `-smp 4` and `-smp 8` twice on aarch64 HVF, asserted every CPU online and TLB shootdown, reached rc, and read/reset the expected number of `sysstat` lines.
- Re-homed three legacy defect-ledger items: the aarch64 HVF fork-child stale-instruction/argv fault, the x86_64 silent triple fault under eight-way bulk transfer, and the aarch64 scheduler resume note-delivery bug. The fork-child and note-delivery items were fixed with evidence; the x86_64 triple-fault item stayed waived.
- On x86_64 KVM, stress runs were clean 50/50 at two CPUs and 25/25 at one and four CPUs. Eight-way runs stalled repeatedly. A held-guest diagnosis found scheduler serial output and its lock causing a self-sustaining preemption/print storm; a print cap was added, but no clean post-fix eight-way series was recorded.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Accounting unit tests, format/reset pins, perfbench comparison, x86_64 builds | Per-CPU `#c/sysstat` accounting remains pending in the requirements ledger despite the implementation report. |
| QEMU aarch64 | Two rounds each of 4- and 8-CPU online/sysstat evidence on HVF | The full HVF series remained owed; a loaded-host `timetest` failure also occurred on unmodified main. |
| QEMU x86_64 | Clean stress at 1, 2, and 4 CPUs; detailed 8-CPU stall captures | No clean 8-way soak and no closure of the waived x86_64 triple-fault item. |
| Minimega | None | Multi-CPU one-guest evidence is not a cluster run. |
| Physical | None | No SMP hardware validation. |
| CI/venue | x86_64 review ran on an i7-1260P under KVM and TCG | The stall was not reduced to a passing claim, and the original triple-fault signature was not reproduced. |

The x86_64 review is a good example of evidence preservation: an early classifier called SeaBIOS's normal “could not read the boot disk” line a failure, but the actual driver verdict was a burst timeout. The report keeps that distinction and analyzes the real stall rather than accepting the superficial signature.

## Deferrals and current status

The full arm64 HVF series, the remaining legacy defect closures, multi-CPU x86_64 scale-out, and per-CPU accounting are still pending in the current requirements ledger. The full arm64 HVF series and a clean x86_64 eight-way soak remain the decisive missing evidence. The print cap is a mitigation to re-test, not a completed closure. Any current claim of scale-out must distinguish the working accounting code from the unclosed verification work.

## Current documentation

- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Testing and CI](../../development/testing-and-ci.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Per-CPU accounting and 4/8-CPU report](../../../.planning/phases/08-smp-scale-out-and-deferred-verification/08-SMP14-REPORT.md)
- [x86_64 scale-out and eight-way stall review](../../../.planning/phases/08-smp-scale-out-and-deferred-verification/08-X8664-REVIEW.md)
- [Legacy defect-ledger triage and re-homing](../../../.planning/phases/08-smp-scale-out-and-deferred-verification/08-WINDOWS-TRIAGE.md)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
