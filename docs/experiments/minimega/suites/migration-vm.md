# `migration.vm` suite

> **Status:** Planning only; the flow is proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** Live migration of a running Linux r9SL microVM. This is distinct from stationary `vm.cluster-windows`.

The proposed subset requires nested r9SL and `/dev/vm/clone` on source and target, plus a Wayland display and v9fs export. Missing `/dev/vm/clone` is a named failure, never a skip or pass.

```mermaid
flowchart LR
  T[term01<br/>Wayland display and input]
  FS[fossil01<br/>v9fs continuity export]
  S[cpu01<br/>source r9SL and dev vm clone]
  D[cpu02<br/>target r9SL and dev vm clone]
  L[Linux microVM<br/>dirty GPA and monotonic clock]
  T --- S
  FS --- S
  FS --- D
  S -->|live migration| D
  S --- L
```

## `mig.c7-r9sl-wayland`

**Functional oracle:** Migrate a running Linux microVM with Wayland/v9fs continuity, each dirty GPA copied at most once, monotonic clock preserved, a **≤25 ms specification pause benchmark**, and `RFNOLEGACY` intact. ADR Gate 4c is an alias of this ID.

This **proposed flow** preflights the mandatory clone device, tracks every dirty GPA copy, and drives both Wayland and v9fs after migration. Pause time is recorded separately from functional correctness.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as cpu01 source r9SL
  participant D as cpu02 target r9SL
  participant L as Running Linux microVM
  participant W as Wayland client
  participant F as v9fs export
  Note over R,F: Proposed setup, unexecuted
  R->>S: Require dev vm clone on source or fail by name
  R->>D: Require dev vm clone on target or fail by name
  R->>L: Boot Linux workload with RFNOLEGACY and monotonic-clock probe
  L->>W: Establish Wayland frame and input stream
  L->>F: Open and update v9fs file
  Note over R,F: Proposed stimulus and messages
  R->>S: Begin live migration and track each dirty GPA copy
  S->>D: Pre-copy each dirty GPA at most once and transfer final VM state
  D->>L: Resume same Linux microVM on target
  L->>W: Continue Wayland input and frames without new client session
  L->>F: Continue v9fs reads writes and open-file state
  L->>L: Verify clock remains monotonic and RFNOLEGACY remains set
  Note over R,F: Proposed assertions
  R->>R: Verify running-VM continuity and every dirty GPA copied at most once
  R->>R: Verify Wayland v9fs monotonic clock and RFNOLEGACY assertions
  R->>R: Record pause duration separately against 25 ms specification benchmark
  Note over R,F: Proposed teardown
  R->>D: Preserve GPA copy map clock Wayland v9fs and flag evidence
  R->>R: Stop microVM and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#53-migrationvm); [M8 verification plan](../../../r9-m8-cluster-verification-plan.md), line 795; [mandatory `/dev/vm/clone` requirement](../../../minimega-experiments/VERIFICATION.md#5-mandatory-negative-and-adversarial-checks).

## Benchmarks

The **≤25 ms pause** is a specification benchmark until an approved venue budget makes it blocking. It is not interchangeable with the functional GPA-copy, continuity, clock, or `RFNOLEGACY` requirements.
