# `vm` suite

> **Status:** Planning only; the flow is proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** Stationary multi-node r9SL window creation. It does not test C7 migration continuity.

The proposed subset runs Linux microVMs on multiple compute nodes while a terminal hosts remote X11/Wayland display and dynamic `/dev/wsys` windows. Nested r9SL and graphical capabilities are mandatory preflights.

```mermaid
flowchart LR
  T[term01<br/>rio display and dynamic dev wsys]
  C1[cpu01<br/>r9SL Linux microVM]
  C2[cpu02<br/>r9SL Linux microVM]
  X[X11 remote application]
  W[Wayland remote application]
  C1 --- X
  C2 --- W
  X -->|remote window protocol| T
  W -->|remote window protocol| T
```

## `vm.cluster-windows`

**Functional oracle:** Multiple compute nodes run r9SL with remote X11/Wayland apps and dynamic `/dev/wsys` windows; **<16 ms frame time** is a benchmark.

This **proposed flow** starts workloads on at least two compute nodes, creates both protocol windows dynamically, and verifies input/frame behavior without migrating either VM.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C1 as cpu01 r9SL
  participant C2 as cpu02 r9SL
  participant X as Remote X11 app
  participant W as Remote Wayland app
  participant T as term01 dev wsys
  Note over R,T: Proposed setup, unexecuted
  R->>C1: Require nested r9SL and boot stationary Linux microVM
  R->>C2: Require nested r9SL and boot second stationary Linux microVM
  R->>T: Start rio with dynamic dev wsys instrumentation
  Note over R,T: Proposed stimulus and messages
  C1->>X: Launch remote X11 application
  X->>T: Create dynamic dev wsys X11 window
  C2->>W: Launch remote Wayland application
  W->>T: Create dynamic dev wsys Wayland window
  T->>X: Inject X11 input and resize
  X-->>T: Render updated X11 frame
  T->>W: Inject Wayland input and resize
  W-->>T: Render updated Wayland frame
  R->>T: Record frame-time distribution separately as benchmark
  Note over R,T: Proposed assertions
  R->>R: Verify multiple compute nodes run r9SL simultaneously
  R->>R: Verify remote X11 Wayland and dynamic dev wsys windows operate
  R->>R: Report under 16 ms target separately from functional verdict
  Note over R,T: Proposed teardown
  R->>T: Preserve window maps input frames VM identities and benchmarks
  R->>R: Stop applications microVMs and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#10-fleet-vm-and-inference); [virtual machines and Linux subsystem design](../../../r9-virtual-machines-and-linux-subsystem.md), lines 311-320.

## Benchmarks

The **<16 ms frame-time** target is a specification benchmark until an approved venue budget makes it blocking. Multi-node r9SL execution, X11/Wayland continuity, and dynamic `/dev/wsys` behavior are functional assertions.
