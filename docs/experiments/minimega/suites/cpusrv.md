# `cpusrv` suite

> **Status:** Planning only; all three flows are proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** r9cpu cutover/devdraw behavior, group admission, and cpusrv-specific ancestral revocation.

The proposed subset places the terminal client, CPU service, delegated worker, and unauthorized callers on separate guests. The local pipe and devdraw storage fixture are instrumentation points for the compound cutover oracle.

```mermaid
flowchart LR
  DA[da01<br/>Dan root and revocation]
  T[term01<br/>terminal client and devdraw]
  C[cpu01<br/>cpusrv and worker99 child]
  M[cpu02<br/>Moe unauthorized]
  E[term02<br/>Eve unauthorized]
  S[cpu03<br/>aligned storage fixture]
  DA --> C
  T -->|compound r9cpu session| C
  C --> S
  M --> C
  E --> C
```

## `cpu.gen1-cutover-devdraw`

**Functional oracle:** Prove transcript continuity, compound handshake, local pipe short-circuit, terminal-cap injection, devdraw walk/open/read, and a correctly unpadded aligned storage read.

This **proposed flow** records the handshake transcript across cutover and compares the exact bytes returned from an aligned storage object, including the absence of padding.

```mermaid
sequenceDiagram
  participant R as Runner
  participant T as term01 terminal
  participant C as cpu01 cpusrv
  participant P as Local pipe endpoint
  participant D as devdraw and aligned storage
  Note over R,D: Proposed setup, unexecuted
  R->>T: Start terminal with devdraw fixture and terminal capability
  R->>C: Start cpusrv with local pipe and aligned storage instrumentation
  Note over R,D: Proposed stimulus and messages
  T->>C: Begin compound handshake and record transcript
  C->>P: Exercise local pipe short-circuit during cutover
  P-->>C: Return local response without remote round trip
  C->>T: Inject terminal capability and complete cutover
  T->>C: Continue handshake transcript on cut-over session
  T->>D: Walk devdraw path then open and read object
  D-->>T: Return expected devdraw data
  T->>D: Read aligned storage object with known unpadded length
  D-->>T: Return exact aligned unpadded bytes
  Note over R,D: Proposed assertions
  R->>R: Verify continuous transcript compound handshake and pipe short-circuit
  R->>R: Verify terminal-cap injection and devdraw walk open read
  R->>R: Verify aligned read length bytes and absence of padding
  Note over R,D: Proposed teardown
  R->>C: Preserve transcripts pipe trace capabilities and byte comparisons
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1288-1292.

## `cpu.group-admission`

**Functional oracle:** Reject Moe/Eve before Phase 2 or `rfork` when the required CPU-service group is absent.

The **proposed flow** instruments both Phase 2 and `rfork` boundaries and proves neither is reached by either unauthorized caller.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C as cpu01 cpusrv
  participant M as Moe without CPU group
  participant E as Eve without CPU group
  Note over R,E: Proposed setup, unexecuted
  R->>C: Require CPU-service group and instrument Phase 2 and rfork
  R->>M: Provision valid identity without required group
  R->>E: Provision valid identity without required group
  Note over R,E: Proposed stimulus and messages
  M->>C: Begin CPU-service admission handshake
  C->>C: Evaluate group before Phase 2 or rfork
  C-->>M: Reject admission before privileged transition
  E->>C: Begin independent CPU-service admission handshake
  C->>C: Evaluate group before Phase 2 or rfork
  C-->>E: Reject admission before privileged transition
  R->>C: Inspect Phase 2 rfork and child-process audit
  Note over R,E: Proposed assertions
  R->>R: Verify both Moe and Eve rejected before Phase 2 or rfork
  R->>R: Verify no unauthorized child session or CPU service was created
  Note over R,E: Proposed teardown
  R->>C: Preserve admission denials and boundary audit
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1293-1294.

## `cpu.ancestral-revocation`

**Functional oracle:** Revoking Dan revokes Dan-signed worker99's live session, zeroizes lane keys, and posts kill to the child.

This **proposed flow** includes the cpusrv-specific child-kill and lane-key teardown assertions that distinguish it from the mesh ancestral-revocation scenario.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as Dan revocation authority
  participant W as worker99 live session
  participant C as cpusrv parent and child
  Note over R,C: Proposed setup, unexecuted
  R->>DA: Establish Dan-signed worker99 chain
  W->>C: Open live CPU session and spawn child with lane keys
  C-->>R: Report live session child PID and nonzero lane-key handles
  Note over R,C: Proposed stimulus and messages
  R->>DA: Revoke Dan ancestor
  DA->>C: Hot-reload ancestral revocation
  C->>W: Revoke live worker99 session
  C->>C: Zeroize all session lane keys
  C->>C: Post kill to worker99 child
  W--xC: Attempt operation on revoked session
  R->>C: Inspect key storage child status and session table
  Note over R,C: Proposed assertions
  R->>R: Verify worker99 live session revoked through Dan ancestor
  R->>R: Verify lane keys zeroized and kill posted to child
  R->>R: Verify no post-revocation operation or surviving child session
  Note over R,C: Proposed teardown
  R->>C: Preserve revocation key-scrub kill and child-reap evidence
  R->>R: Reap child and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1295-1296.

## Benchmarks

This suite defines no performance targets. Cutover or revocation timings are optional separate benchmarks and cannot replace transcript, admission, key-zeroization, or child-kill assertions.
