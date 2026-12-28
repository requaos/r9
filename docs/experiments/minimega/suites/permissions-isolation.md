# `permissions.isolation` suite

> **Status:** Planning only; both flows are proposed and unexecuted.
> **Reference baseline:** the canonical experiment catalog and current kernel/pager source and fixtures as of 2026-12-28.
> **Scope:** Hardware-MMU/namespace isolation and BulkPage pager scenarios. Software-RAM-encryption and PKEY variants are excluded.

The proposed subset uses one guest for process isolation and a second guest or device path for ciphertext DMA. Hardware tracing and fault injection are required capabilities; the topology does not imply they already exist.

```mermaid
flowchart LR
  T[term01<br/>untrusted parent and child processes]
  K[hardware MMU and kernel namespace]
  P[cpu01<br/>BulkPage pager]
  D[ciphertext DMA source]
  M[authenticated page cache and memory]
  T --> K
  D -->|ciphertext DMA| P
  P -->|fault-time plaintext| M
  K --> M
```

## `perm.mmu-rfnolegacy`

**Functional oracle:** Hardware MMU isolates process address spaces; `RFNOLEGACY` survives fork/exec and rejects untrusted pre-flag bind/mount/open/walk/inherit; bounce frames are scrubbed.

This **proposed flow** tests the flag across both process transitions and every blocked bind/mount/open/walk/inherit operation, then inspects bounce buffers after use. A pass requires address-space denial as well as syscall/namespace denial.

```mermaid
sequenceDiagram
  participant R as Runner
  participant P as Untrusted parent
  participant K as Kernel and hardware MMU
  participant C as Forked and execed child
  participant S as Trusted server
  Note over R,S: Proposed setup, unexecuted
  R->>P: Start process with private address space and RFNOLEGACY
  R->>S: Export trusted fixture and instrument bounce frames
  Note over R,S: Proposed stimulus and messages
  P->>K: Attempt access to another process address space
  K-->>P: Fault and deny cross-process access
  P->>K: Fork child while retaining RFNOLEGACY
  K->>C: Create child with isolated MMU context
  C->>K: Exec untrusted test image
  K-->>C: Preserve RFNOLEGACY across exec
  C->>K: Attempt untrusted bind mount open walk and inherit
  K-->>C: Reject every untrusted operation
  C->>S: Attempt permitted authenticated channel with bounce frames
  S-->>C: Complete permitted exchange
  K->>K: Scrub bounce frames after use
  Note over R,S: Proposed assertions
  R->>R: Verify MMU isolation and RFNOLEGACY after fork and exec
  R->>R: Verify bind mount open walk and inherit all rejected
  R->>R: Verify bounce-frame scrubbing and no plaintext residue
  Note over R,S: Proposed teardown
  R->>K: Preserve fault flags operation and scrub evidence
  R->>R: Kill test processes and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#34-permissionsisolation); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 373-382.

## `perm.bulkpage-pager`

**Functional oracle:** Ciphertext DMA is authenticated before decryption, decrypted once on fault at counter `1 + 64*page_idx`, uses the required cache/non-temporal writes, and scrubs SIMD registers.

The **proposed flow** first submits tampered ciphertext, then valid ciphertext, and counts decryptions across repeated accesses to the same faulted page. Counter and memory-write traces are functional evidence, not timing benchmarks.

```mermaid
sequenceDiagram
  participant R as Runner
  participant D as Ciphertext DMA source
  participant P as BulkPage pager
  participant M as Page memory and cache
  participant C as Faulting process
  Note over R,C: Proposed setup, unexecuted
  R->>D: Prepare authenticated ciphertext pages and one tampered page
  R->>P: Instrument authentication counters decryption writes and SIMD state
  R->>C: Map pages without pre-decrypting them
  Note over R,C: Proposed stimulus and messages
  D->>P: DMA tampered ciphertext page
  P->>P: Authenticate before any decryption
  P-->>D: Reject authentication failure with zero plaintext output
  D->>P: DMA valid ciphertext for page_idx
  C->>P: Trigger first page fault
  P->>P: Verify tag and decrypt once at counter 1 + 64*page_idx
  P->>M: Install plaintext with required cache and non-temporal writes
  P->>P: Scrub SIMD registers
  C->>M: Access same page repeatedly without another fault decryption
  R->>P: Read trace and compare plaintext digest
  Note over R,C: Proposed assertions
  R->>R: Verify authentication precedes decryption and tamper fails closed
  R->>R: Verify exact counter one decryption and required write path
  R->>R: Verify correct plaintext and scrubbed SIMD registers
  Note over R,C: Proposed teardown
  R->>P: Preserve traces digests and register-scrub evidence
  R->>R: Scrub test pages and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#34-permissionsisolation); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 384-393.

## Benchmarks

No performance target is part of this suite. DMA/page-fault latency, if collected, is a separate benchmark and cannot replace authentication, counter, write-path, or scrubbing assertions.
