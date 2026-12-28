# `permissions.leases` suite

> **Status:** Planning only; all four flows are proposed and unexecuted.
> **Reference baseline:** canonical lease, client-set, and wire-framing source and host fixtures as of 2026-12-28.
> **Scope:** Lease cohorts and revocation, pooled-transport fencing, lease-capability validation, and wire replay/splicing resistance.

The proposed subset places readers and the writer on separate guests so cache hits, revocations, and transport failures are observable. Fossil holds the leased object; the network fault/capture point is a test capability, not an assumed working feature.

```mermaid
flowchart LR
  FS[fossil01<br/>leased object and writer state]
  W[cpu01<br/>writer]
  R1[term01<br/>reader Larry]
  R2[term02<br/>reader Curly]
  R3[cpu02<br/>reader Bob]
  E[cpu03<br/>reader or attacker Eve]
  N[network capture and fault point]
  W --- FS
  R1 --- FS
  R2 --- FS
  R3 --- FS
  E --- N
  N --- FS
```

## `perm.lease-cohort-revoke`

**Functional oracle:** Three readers form an inline `ClientSet`; repeat reads avoid the wire; the writer is excluded from revoke targets; acknowledgements grant the writer; dirty state flushes and the next read is coherent.

This **proposed flow** counts storage-wire reads before and after caching and records the revoke recipient set and acknowledgements explicitly.

```mermaid
sequenceDiagram
  participant R as Runner
  participant FS as fossil01
  participant A as Reader Larry
  participant B as Reader Curly
  participant C as Reader Bob
  participant W as Writer
  Note over R,W: Proposed setup, unexecuted
  R->>FS: Create versioned object and enable inline ClientSet leases
  R->>A: Start three readers and writer through native cc
  Note over R,W: Proposed stimulus and messages
  A->>FS: Initial read and lease request
  B->>FS: Initial read and lease request
  C->>FS: Initial read and lease request
  FS-->>A: Content plus cohort lease
  FS-->>B: Content plus cohort lease
  FS-->>C: Content plus cohort lease
  A->>A: Repeat read from lease cache
  B->>B: Repeat read from lease cache
  C->>C: Repeat read from lease cache
  W->>FS: Request write lease
  FS->>A: Revoke read lease
  FS->>B: Revoke read lease
  FS->>C: Revoke read lease
  A-->>FS: Acknowledge revoke
  B-->>FS: Acknowledge revoke
  C-->>FS: Acknowledge revoke
  FS-->>W: Grant write only after all acknowledgements
  W->>FS: Flush dirty state and release write
  A->>FS: Read next generation
  FS-->>A: Return flushed coherent content
  Note over R,W: Proposed assertions
  R->>R: Verify three-member inline ClientSet and zero repeat-read wire requests
  R->>R: Verify writer absent from revoke targets and blocked until acknowledgements
  R->>R: Verify dirty flush and coherent next read
  Note over R,W: Proposed teardown
  R->>FS: Preserve lease traces request counts and content digests
  R->>R: Remove fixtures and isolated run resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#32-permissionsleases); [host lease suite](../../../../tools/perm-suites/tests/suite2_leases.rs); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 319-336.

## `perm.lease-pooled-fence`

**Functional oracle:** After 5 s only silent Eve is fenced and the generation advances; Bob remains healthy on the pooled transport and the writer unblocks.

The **proposed flow** suppresses only Eve's acknowledgement while Bob shares the pooled transport, distinguishing per-client fencing from transport-wide failure. The 5 s boundary is a functional timeout in the source oracle, not a performance score.

```mermaid
sequenceDiagram
  participant R as Runner
  participant FS as fossil01
  participant E as Silent Eve
  participant B as Healthy Bob
  participant W as Writer
  Note over R,W: Proposed setup, unexecuted
  R->>FS: Establish Eve and Bob leases on one pooled transport
  R->>W: Queue writer behind outstanding leases
  Note over R,W: Proposed stimulus and messages
  W->>FS: Request write and trigger revocations
  FS->>E: Send revoke on pooled transport
  FS->>B: Send revoke on pooled transport
  E--xFS: Suppress acknowledgement for 5 seconds
  B-->>FS: Acknowledge promptly
  FS->>FS: Fence only Eve and advance generation after 5 seconds
  FS-->>W: Unblock and grant writer
  B->>FS: Read using healthy pooled connection
  FS-->>B: Return current generation without fencing Bob
  Note over R,W: Proposed assertions
  R->>R: Verify only Eve fenced and generation advanced at timeout
  R->>R: Verify Bob healthy throughout and writer unblocked
  Note over R,W: Proposed teardown
  R->>FS: Collect pooled-transport lease and generation traces
  R->>R: Restore fault point and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#32-permissionsleases); [host lease suite](../../../../tools/perm-suites/tests/suite2_leases.rs).

## `perm.lease-capability-validation`

**Functional oracle:** Old-generation and wrong-client capabilities fail as stale/forged; the current writer capability succeeds.

This **proposed flow** uses three distinct capabilities and checks both negative classifications before proving the positive writer path.

```mermaid
sequenceDiagram
  participant R as Runner
  participant FS as fossil01
  participant O as Old-generation holder
  participant X as Wrong client
  participant W as Current writer
  Note over R,W: Proposed setup, unexecuted
  R->>FS: Mint old wrong-client and current-writer capabilities
  R->>FS: Advance lease generation and bind current capability to writer
  Note over R,W: Proposed stimulus and messages
  O->>FS: Present old-generation capability
  FS-->>O: Reject as stale
  X->>FS: Present capability bound to another client
  FS-->>X: Reject as forged or wrong-client
  W->>FS: Present current writer capability and flush write
  FS-->>W: Accept capability and commit write
  R->>FS: Read committed generation and validation audit
  FS-->>R: Return writer content and both denial records
  Note over R,W: Proposed assertions
  R->>R: Verify stale and forged failures are distinct and fail closed
  R->>R: Verify only current writer capability succeeds
  Note over R,W: Proposed teardown
  R->>FS: Preserve capability generations identities and verdicts
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#32-permissionsleases); [host lease suite](../../../../tools/perm-suites/tests/suite2_leases.rs).

## `perm.wire-anti-splicing-replay`

**Functional oracle:** Drop stale-sequence replay and reject cross-channel payload/FID splicing through keyed BLAKE3 AAD verification. This is a wire attack, not the lease-capability test above.

The **proposed flow** captures valid authenticated frames, then injects a stale replay and two cross-channel splices without changing the legitimate channel keys.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Channel A sender
  participant B as Channel B sender
  participant N as Capture and fault point
  participant FS as fossil01 receiver
  Note over R,FS: Proposed setup, unexecuted
  R->>A: Establish keyed channel A with valid FID and sequence
  R->>B: Establish keyed channel B with different context
  R->>N: Capture valid frames and keyed BLAKE3 AAD inputs
  Note over R,FS: Proposed stimulus and messages
  A->>N: Send valid authenticated frame
  N->>FS: Forward valid frame and record accepted sequence
  N->>FS: Replay stale-sequence copy
  FS-->>N: Drop replay without applying operation
  N->>FS: Splice channel A payload with channel B FID and AAD
  FS-->>N: Reject keyed BLAKE3 AAD verification
  N->>FS: Splice channel B payload into channel A frame
  FS-->>N: Reject cross-channel authentication
  A->>FS: Send next legitimate in-sequence frame
  FS-->>A: Accept only the valid operation
  Note over R,FS: Proposed assertions
  R->>R: Verify stale replay dropped and both splices rejected
  R->>R: Verify no forged FID operation or state mutation occurred
  Note over R,FS: Proposed teardown
  R->>N: Preserve captures injected frames and receiver audit
  R->>R: Remove fault fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#32-permissionsleases); [permission test plan](../../../../.planning/r9-permissions-and-test-plan.md), lines 296-304.

## Benchmarks

The 5 s fencing timeout is part of the named functional state transition. Any additional latency or throughput measurements are benchmarks and must be reported separately with venue details.
