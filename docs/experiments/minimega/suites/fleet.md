# `fleet` suite

> **Status:** Planning only; the flow is proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** One declarative join/rollback experiment with two explicit topology profiles, not two scenario IDs.

The canonical attempt declares all 13 nodes below. Each peer pulls its Scenario 2 configuration after `da01` installs Scenario 1A; `cpu02` is the intentional rollback target.

```mermaid
flowchart LR
  DA[da01<br/>Scenario 1A and domain records]
  FS[fossil01<br/>Scenario 2 peer]
  V1[venti01]
  V2[venti02]
  V3[venti03]
  C1[cpu01]
  C2[cpu02<br/>broken route and rollback]
  C3[cpu03]
  C4[cpu04]
  C5[cpu05]
  C6[cpu06<br/>canonical-only peer]
  T1[term01]
  T2[term02]
  DA --> FS
  DA --> V1
  DA --> V2
  DA --> V3
  DA --> C1
  DA --> C2
  DA --> C3
  DA --> C4
  DA --> C5
  DA --> C6
  DA --> T1
  DA --> T2
```

The optional compatibility attempt has 12 nodes: the same set except `cpu06`. It is a fresh attempt with independent evidence, not a reduced retry of a failed canonical run.

```mermaid
flowchart LR
  DA[da01]
  FS[fossil01]
  V[venti01..03<br/>3 peers]
  C[cpu01..05<br/>5 peers including cpu02]
  T[term01..02<br/>2 peers]
  DA --> FS
  DA --> V
  DA --> C
  DA --> T
```

Both diagrams are proposed node sets. The canonical run has 12 joining peers; the compatibility run has 11 joining peers. The older `tools/perm-suites/cluster_topology.mm` draft instead includes `cpu01..06` and only `term01`; that different historical permission-suite profile is not this fleet compatibility attempt.

## `fleet.declarative-join-rollback`

**Functional oracle:** `da01` installs Scenario 1A; selected peers join via Scenario 2 and single-use tokens; a broken `cpu02` route triggers lease wakeup and automatic rollback to the prior generation within the **15 s specification benchmark**. Run the declared 13-node profile and optionally the 12-node compatibility profile as separate attempts, not separate IDs.

This **proposed flow** verifies autonomous joins and token single-use before pushing the broken route. It then checks `QTLEASED` wakeup, failed domain connectivity, and watchdog reversion without operator intervention. Rollback time is recorded separately from the functional verdict.

```mermaid
sequenceDiagram
  autonumber
  participant R as Runner
  participant DA as da01 Scenario 1A
  participant P as Selected joining peers
  participant C as cpu02 config agent
  participant FS as fossil01 domain records
  Note over R,FS: Proposed setup, unexecuted, choose 13-node or optional 12-node profile
  R->>DA: Install Scenario 1A and publish peer manifests
  R->>P: Issue one Scenario 2 single-use join token per selected peer
  R->>C: Establish known-good prior generation on cpu02
  Note over R,FS: Proposed stimulus and messages
  P->>DA: Join autonomously with Scenario 2 manifests and tokens
  DA-->>P: Accept each selected peer and consume each token
  P--xDA: Attempt token replay and verify rejection
  DA->>FS: Push intentionally broken cpu02 route through n/dom
  FS->>C: Invalidate QTLEASED config lease
  C->>C: Wake and run r9-rebuild test with watchdog
  C--xFS: Probe domain route and observe connectivity failure
  C->>C: Automatically revert cpu02 to prior generation without operator action
  C->>FS: Verify restored domain connectivity and healthy generation
  Note over R,FS: Proposed assertions
  R->>R: Verify Scenario 1A all selected Scenario 2 joins and single-use tokens
  R->>R: Verify lease wakeup broken-route failure and automatic prior-generation rollback
  R->>R: Record 15 s rollback target separately as specification benchmark
  Note over R,FS: Proposed teardown
  R->>DA: Preserve profile manifests tokens lease watchdog and generation evidence
  R->>R: Destroy only this profile attempt namespace and disks
```

A canonical GREEN attempt must include `cpu06`; a compatibility GREEN attempt must document its 11 peers. Neither can substitute for the other's topology evidence. NIX.4 and `GATE_FLEET_12VM` are source labels for this one scenario.

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#10-fleet-vm-and-inference); [NIX.4 fleet gate](../../../r9-nixcfg-rebuild-plan.md), lines 582-591; [12-VM compatibility definition](../../../r9-inst-cmd-design.md), line 2782.

## Benchmarks

The **15 s rollback** value is a specification benchmark until an approved venue budget makes it blocking. Join correctness, token consumption, lease wakeup, failed-route detection, automatic prior-generation restoration, and topology-profile identity are functional assertions.
