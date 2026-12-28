# v3.0: r9-owned harness, design lock, crypto/data structures, and AEAD foundations

> **Status:** Complete historical milestone; the initial AEAD engine was host/test-wired, not yet a live two-machine transport.
> **Planning and execution:** 2026-11-22 to 2026-11-25; milestone shipped 2026-11-25.
> **Milestone boundary:** v3.0 Cross-Build Harness and Wire Foundations, 38/38 requirements.
> **Verified against:** `bb68d98` and the milestone audit; later wire and FidTable decisions are linked rather than rewritten.

## Driving plan and event boundary

The v3.0 documents replaced the legacy direction with four rules: r9 owns the golden boot-to-rio gate, Harvey is a read-only artifact supply, design decisions are explicit, and cryptographic/wire foundations are pinned before distributed semantics. The same-day rescope dropped software RAM encryption and Rust rewrites of Harvey's C compilers, pulled SMP forward, and changed the authoritative FidTable to a sharded generational slab.

The milestone comprised 78 plans and 180 tasks across the cross-build harness, design lock, crypto/data structures, and initial AEAD transport. The archive's `e61d7eb..bb68d98` range is an integration locator, not a claim that every commit was one linear feature event.

## Execution and actual outcome

- Moved composed gates into r9, pinned Harvey at `c697666`, made per-architecture trees read-only, and proved two-way image/manifest drift detection plus a one-entry Rust flip and flip-back.
- Committed the threat model and a single `port::rfork` definition with generated header drift checks.
- Added HKDF-SHA256, ChaCha20, keyed BLAKE3, key hierarchy, TPHT, Roaring and inline `ClientSet`, with RFC vectors, independent Python KATs and Miri.
- Built the initial 28-byte-header AEAD wire, per-connection/direction keys, in-band rekey, page ciphertext bodies, extension TLVs and stateless capabilities, and the first FidHandle/FidEntry implementation.
- Closed 3 critical and 9 warning review findings, then re-ran host suites and the recorded owner reviews. At `0dd1037`, KVM, native TCG, and full q35 gates passed; `main` was published at `bb68d98`.
- Preserved plain 9P2000 behavior and the boot-to-rio invariant throughout.

The milestone audit scored 38/38 requirements, 4/4 phases, 10/10 integration links and 4/4 flows, with `tech_debt` rather than “no issues.” It explicitly says no production module constructed the AEAD Session/FidTable at that point and no live authenticated two-machine connection was in scope.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | 14 wire legs with scalar twins, crypto KATs, Miri, user acceptance tests 112/112 on the wire-transport phase and 3/3 on design/crypto | `test-9p` and xtask's own tests were still manual-only outside CI at close. |
| QEMU x86_64 | q35 KVM, TCG and full gates at `0dd1037` | The boot selected plain 9P, not the new AEAD engine. |
| QEMU aarch64 | Quick-pass evidence | Full HVF remained a later obligation. |
| Minimega | None | No live two-machine AEAD proof. |
| Physical | None | No hardware transport or DMA validation. |
| Integration | One manifest flip/flip-back and r9-owned gates | Later native userland and kernel-device work, and then the Harvey retirement, changed the supply model again. |

A fixed-output ISO rebuild initially relied on a cached path. The second owner review forced `--rebuild`, which reproduced the same hash. The audit retracted the stronger claim that the gap fixes had moved linked kernel bytes: host tests proved the fixes, while the booted kernel did not select AEAD. The TPHT home-hit measurement also used fixture-sized banks rather than the production default, and the first FidShard used zero banks; these were recorded, not hidden.

## Deferrals and superseding decisions

- Live authenticated transport, distributed semantics, and service discovery were deferred to the distributed-mesh event.
- The first TPHT-backed FidTable was replaced by the slab design in the early-SMP course correction. The old table-wide insert lock and all-shard probe were removed, not carried forward as current architecture.
- `RFCKEY`, `RFROBASE`, and `RFRANDMEM` were retired; `RFNOLEGACY` later became bit 18. Software RAM encryption, PKEY/WRPKRU shadow frames, and crypto sibling isolation were not implemented and were explicitly retired.
- Manual-only CI coverage, validation TODOs, Miri latency, and documentation mismatches remained milestone tech debt.

## Current documentation

- [9P2000.aead protocol](../../protocols/9p2000-aead.md)
- [Data structures](../../architecture/data-structures.md)
- [Security and safety boundary](../../architecture/security.md)
- [Development with Nix](../../development/nix.md)
- [Decision record](../../reference/decisions.md)

## Original records

- [Milestone archive](../../../.planning/MILESTONES.md)
- [Milestone audit](../../../.planning/milestones/v3.0-MILESTONE-AUDIT.md)
- [Harness verification](../../../.planning/milestones/v3.0-phases/01-stage-p0-cross-build-harness/01-VERIFICATION.md)
- [Crypto/data-structure verification](../../../.planning/milestones/v3.0-phases/03-guide-phase-1-crypto-and-ds-foundations/03-VERIFICATION.md)
- [AEAD verification](../../../.planning/milestones/v3.0-phases/04-guide-phase-2-9p2000-aead-transport-and-fidtable/04-VERIFICATION.md)
- [Second owner-review rebuild and verification summary](../../../.planning/milestones/v3.0-phases/04-guide-phase-2-9p2000-aead-transport-and-fidtable/04-25-SUMMARY.md)
- [Retrospective](../../../.planning/RETROSPECTIVE.md)
