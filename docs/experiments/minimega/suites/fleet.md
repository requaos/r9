# `fleet` suite

> **Status:** Planning only; the flow is proposed and unexecuted on minimega.
> **Reference baseline:** the canonical experiment catalog, Nix rollout design, and current `r9-rebuild`/`QTLEASED` fixtures as of 2026-12-28.
> **Scope:** One declarative join/rollback experiment with two explicit topology profiles, not two scenario IDs.

The canonical attempt declares all 13 nodes below. Each peer pulls the next declarative configuration generation after `da01` installs the baseline generation; `cpu02` is the intentional rollback target.

```mermaid
flowchart LR
  DA[da01<br/>baseline generation and domain records]
  FS[fossil01<br/>joining peer]
  V1[venti01]
  V2[venti02]
  V3[venti03]
  CPU1[cpu01]
  CPU2[cpu02<br/>broken route and rollback]
  CPU3[cpu03]
  CPU4[cpu04]
  CPU5[cpu05]
  CPU6[cpu06<br/>canonical-only peer]
  T1[term01]
  T2[term02]
  DA --> FS
  DA --> V1
  DA --> V2
  DA --> V3
  DA --> CPU1
  DA --> CPU2
  DA --> CPU3
  DA --> CPU4
  DA --> CPU5
  DA --> CPU6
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

**Functional oracle:** `da01` installs the baseline configuration generation; selected peers join by pulling the next declarative configuration with single-use tokens; a broken `cpu02` route triggers lease wakeup and automatic rollback to the prior generation within the **15 s specification benchmark**. Run the declared 13-node profile and optionally the 12-node compatibility profile as separate attempts, not separate IDs.

This **proposed flow** verifies autonomous joins and token single-use before pushing the broken route. It then checks `QTLEASED` wakeup, failed domain connectivity, and watchdog reversion without operator intervention. Rollback time is recorded separately from the functional verdict.

```mermaid
sequenceDiagram
  autonumber
  participant R as Runner
  participant DA as da01 baseline generation
  participant P as Selected joining peers
  participant C as cpu02 config agent
  participant FS as fossil01 domain records
  Note over R,FS: Proposed setup, unexecuted, choose 13-node or optional 12-node profile
  R->>DA: Install baseline generation and publish peer manifests
  R->>P: Issue one next-generation single-use join token per selected peer
  R->>C: Establish known-good prior generation on cpu02
  Note over R,FS: Proposed stimulus and messages
  P->>DA: Join autonomously with next-generation manifests and tokens
  DA-->>P: Accept each selected peer and consume each token
  P--xDA: Attempt token replay and verify rejection
  DA->>FS: Push intentionally broken cpu02 route through n/dom
  FS->>C: Invalidate QTLEASED config lease
  C->>C: Wake and run r9-rebuild test with watchdog
  C--xFS: Probe domain route and observe connectivity failure
  C->>C: Automatically revert cpu02 to prior generation without operator action
  C->>FS: Verify restored domain connectivity and healthy generation
  Note over R,FS: Proposed assertions
  R->>R: Verify baseline all selected next-generation joins and single-use tokens
  R->>R: Verify lease wakeup broken-route failure and automatic prior-generation rollback
  R->>R: Record 15 s rollback target separately as specification benchmark
  Note over R,FS: Proposed teardown
  R->>DA: Preserve profile manifests tokens lease watchdog and generation evidence
  R->>R: Destroy only this profile attempt namespace and disks
```

A canonical GREEN attempt must include `cpu06`; a compatibility GREEN attempt must document its 11 peers. Neither can substitute for the other's topology evidence; both use the one `fleet.declarative-join-rollback` scenario ID.

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#10-fleet-vm-and-inference); [declarative fleet rollout design](../../../r9-nixcfg-rebuild-plan.md), lines 582-591; [twelve-node compatibility definition](../../../r9-inst-cmd-design.md), line 2782.

## Benchmarks

The **15 s rollback** value is a specification benchmark until an approved venue budget makes it blocking. Join correctness, token consumption, lease wakeup, failed-route detection, automatic prior-generation restoration, and topology-profile identity are functional assertions.
