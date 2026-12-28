# AEAD resilience: negotiation, reliability, integrity, durability, and forwarding

> **Status:** Complete integrated implementation with host evidence; feature policy remains default-off and multiple live venues remain outstanding.
> **Planning and execution:** 2026-12-23; owner-approved main landing at `a5643c25` later that day.
> **Milestone boundary:** common protocol foundations, reliable BulkPage, multipath failover, RAS and binary producers, pager integrity and NUMA allocation, lease/durability, burst journal, checkpoint sharding, and forwarding complete on `aead/integration` and merged into local main; shared-file reconstruction remains future work.
> **Verified against:** the resilience execution dashboard, `069dffdd`, `a5643c25`, and `d4acc9f5`.

## Driving plan and event boundary

The resilience program strengthened the existing AEAD transport without a big-bang replacement. It preserved the 28-byte header, two-stage keyed-BLAKE3 authentication, lane/generation keys, exact bodies, page counters, closed syscall table, and legacy behavior when features are not negotiated. Each wave landed implementation, tests, RFC/threat-model updates, and explicit policy boundaries.

## Execution and actual outcome

- **Common foundations:** exact lease lengths, optional version feature tails and dependency closure, detailed ingress outcomes, extension preservation, callback allocation/ordered Control, idle pump, monotonic timers, and r9term advisory skipping.
- **Reliable BulkPage:** authenticated cumulative/selective ACKs, Stage-1-verified NACKs, exact-byte retransmission, bounded retained memory, standalone/piggybacked ACKs, backoff, and bidirectional rekey drain/cancel.
- **Multipath:** four-route authenticated peer table, stream/RPC affinity, one outstanding frame per stream, exact-inner-packet failover, rekey-only `path_epoch_le`, and global replay/byte windows.
- **RAS and binary producers:** typed callbacks isolated from leases, tag/kind correlation, dedup, bounded event ring and `/dev/ras`, plus open-time `EXT_OBINARY` paths.
- **Pager integrity and NUMA:** authority-bound page manifests, ticket sidecars, quarantine and out-of-trap refetch; firmware-derived memory domains with local-first allocation and remote fallback.
- **Lease/durability:** exclusive grants/revocation, complete dirty tracking, generation-fenced writes, and `Tsync`/`Rsync` durability tiers.
- **Burst journal:** versioned persistent journal, flush/FUA, local-commit `Rwrite`, bounded asynchronous drain, sticky errors, and recovery/quarantine.
- **Checkpoint sharding and forwarding:** deterministic rank/run/layer selection without same-name content merging, and bounded upstream forwarding with principal isolation, coalescing, backpressure, durability tiers, and sticky restart uncertainty.

The final clean-worktree verification passed `check`, clippy, full test, test-user twice, and `test-9p` twice across 56 default/scalar legs. Owner approval and fast-forward landing into local main were recorded at `a5643c25` (88 commits ahead of the then-origin, not pushed at that record). The current baseline contains that work; the older “pending main landing” prose is historical.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Every program gate on default and scalar backends, including in-process real ExportSession/sealed Session fixtures | Host fault injection is not q35, multi-node, NVMe power-cut, or physical evidence. |
| QEMU x86_64 | No program-wide q35 boot-to-rio evidence | q35 golden venue remained outstanding. |
| QEMU aarch64 | Existing AEAD gates provided background, not full resilience coverage | Real multi-QEMU checkpoint and two-node forwarding venues remained outstanding. |
| Minimega | None | No native multi-node resilience experiment. |
| Physical | None | Real `#S`/NVMe power-cut evidence for the burst-journal path and firmware-topology venue evidence for NUMA-local allocation are missing. |
| Integration | All ten resilience work areas complete on integration and landed locally | `IMPLEMENTED_FEATURES = 0` and default policies zero; legacy behavior remains the default. |

Several features are programmatic rather than fully wired into mount policy: pager integrity manifests need mount-specific `PageRefetcher` registration, the burst-journal `MNT_BURST_BUFFER` is not a namec mount flag and recovery is API-only, and checkpoint-sharding options are not architecture `mount(2)` flags. `Tstream` remains synchronous. These are not presented as finished operator-facing features.

## Deferrals and superseding decisions

- **Shared-file reconstruction is future work**, requiring a separately locked manifest specification for logical/physical ranges, authority/versioning, crash/snapshot semantics, concurrent publication, degraded reads, and recovery. Roaring filters and deterministic union hashing are not substitutes.
- q35 boot-to-rio, real multi-QEMU checkpoint, two-node forwarding/proxy restart, NUMA firmware-topology, and hardware power-cut evidence remain open.
- Feature bits remain default-disabled behind explicit mount/server policy. Codec presence is not default enablement.
- Metadata multipath, pager prefetch, fake asynchronous success, and `AuthoritativeCommit` claims are outside scope. Transport ACK alone never proves VFS acceptance or durable storage.

## Current documentation

- [9P2000.aead protocol](../../protocols/9p2000-aead.md)
- [Security and safety boundary](../../architecture/security.md)
- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [Resilience execution dashboard](../../../.planning/aead-execution-dashboard.md)
- [Locked resilience specification](../../9p2000-aead-improvements-spec.md)
- [Resilience implementation plan](../../9p2000-aead-improvements-implementation-plan.md)
- [Final verification record `a5643c25`](https://github.com/requaos/r9/commit/a5643c25)
- [Owner approval/main landing `d4acc9f5`](https://github.com/requaos/r9/commit/d4acc9f5fc3778ca8f46698525dc7c6f03265968)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
