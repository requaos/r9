# Early SMP and memory pools: course correction to two-CPU pressure gates

> **Status:** Complete historical feature event; scale-out beyond two CPUs is a separate partial event.
> **Planning:** 2026-11-25; execution 2026-11-25 to 2026-11-29; owner clearance 2026-12-01.
> **Milestone boundary:** early SMP, course correction, and memory pools; all 27 executed implementation plans were accepted at the fourth owner review.
> **Verified against:** the fourth owner review record, `307f63e`, and the final requirements ledger.

## Driving plan and event boundary

The v3.0 rescope required a minimal two-CPU kernel before distributed and storage work. The work first repaired integration debt and corrected the design, then brought up SMP on aarch64 and x86_64, and finally added demand loading, frame pools, eviction, and SIMD set operations. The work explicitly replaced the superseded cryptographic-memory plan with hardware MMU isolation and non-cryptographic page management.

## Execution and actual outcome

- Restored CI, made `boot-iso` a pure derivation, wired `test-9p` and xtask tests into the standard test path, and reconciled unsafe documentation.
- Replaced the TPHT-backed authoritative FidTable with a safe, sharded generational slab: server-assigned nonzero handles, lock-free single-slot reads, per-shard writer serialization, and owner checks. Retired `RFCKEY`, `RFROBASE`, and `RFRANDMEM`; established `RFNOLEGACY` at bit 18.
- Added ranked IRQ-safe locks, per-CPU state and run queues with stealing, TLB shootdown, aarch64 PSCI/AP bring-up and x86_64 MADT/APIC trampoline bring-up. Migrated default gates to `-smp 2` while retaining single-CPU controls.
- Added Roaring clean/dirty/active/pinned frame pools, a 64-byte `SuperpageResidency`, TPHT page cache, demand-loaded read-only text, dirty tracking, pin guards, AVX2/NEON set kernels, and XSAVE/FXSAVE selection.
- Added an opt-in in-kernel AEAD loopback for real two-CPU stress, plus small-memory pressure gates on both architectures.
- Closed scale prerequisites: high BARs and frames, IOMMU reporting, UEFI boot, heap growth, and host-aware large-memory gates. CI reached 19/19 at `307f63e`; the owner cleared the early-SMP work on 2026-12-01 after the aarch64 HVF series passed.

Notable deviations included a loopback coroutine overflowing the 16 KiB kernel stack (fixed with 32 KiB and a guard page), an evictor that reclaimed too little and selected hot pages (fixed with batching and unmapped preference), and a large-memory CI failure initially misdiagnosed from timing alone (fixed by making the gate host-aware rather than guessing).

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | `check`, clippy, 1,375+ tests, Miri on lock/cache/allocator paths, repeated stress runs | Some Miri workloads were explicitly skipped or long-running; not every module had equal coverage. |
| QEMU aarch64 | Two-CPU HVF and TCG stress/pressure, quick pass, and owner-reported final HVF clearance | The clearance was recorded by the owner after main had moved; it was not a fresh verifier-reconstructed commit matrix. |
| QEMU x86_64 | KVM and TCG smoke, SMP stress, memory pressure, high-address, UEFI and large-memory gates | AVX2-model smoke was not rerun during the final scale closure because that path was unchanged. |
| Minimega | None | Two-CPU QEMU is not multi-node minimega evidence. |
| Physical | None | IOMMU was detected/reported, not programmed; no physical DMA or board validation. |
| CI | 10/10 xtask and 19/19 gates at `307f63e` | Earlier large-memory runs were red until host resource rules were fixed. |

The pressure criterion changed honestly: `pinned_skipped > 0` was unreachable from the image's userland, so it became a host-tested invariant rather than a fake guest assertion. Actual pressure then showed positive eviction/reclaim with zero free failures.

## Deferrals and superseding decisions

- More than two CPUs, the full arm64 HVF series, deferred legacy harness-defect items, and per-CPU load/idle/IRQ accounting moved to the scale-out event.
- The geometric chunk spine was deferred to distributed work. Software RAM encryption and crypto `rfork` flags remained retired.
- An aarch64 heap supplier, IOMMU translation policy, GRUB/OVMF patch policy, and frame hand-out ordering remained explicit owner decisions rather than silent completions.
- The early FidTable's slab handle layout and later distributed lease/reclaim semantics should be read from current docs, not inferred from the initial v3.0 TPHT implementation.

## Current documentation

- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Data structures](../../architecture/data-structures.md)
- [9P2000.aead protocol](../../protocols/9p2000-aead.md)
- [Security and safety boundary](../../architecture/security.md)
- [Testing and CI](../../development/testing-and-ci.md)

## Original records

- [Fourth owner review and final clearance](../../../.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-OWNER-STOP-4.md)
- [Slab FidTable execution summary](../../../.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-06-SUMMARY.md)
- [Stress/pressure execution summary and post-script](../../../.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-21-SUMMARY.md)
- [Early-SMP context and decisions](../../../.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-CONTEXT.md)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
