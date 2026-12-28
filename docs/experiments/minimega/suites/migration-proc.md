# `migration.proc` suite

> **Status:** Planning only; all five flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `R9PSNAP\0`/`R9LOGIN\0` migration, `migctl`/`migd` commands, and host/QEMU migration fixtures as of 2026-12-28.
> **Scope:** Process live swap, negative target security, CRL rollback, pre-copy rekeying, and proactive drain.

The proposed subset uses source/target compute nodes, Fossil leases, and Venti capabilities. Capture points at `cpu03` and `venti01` are mandatory for `mig.c1-live-swap`. The standalone nine-node `r9mig` topology is not used.

Current migration command and fixture surfaces are:

- `migd --serve [--live|--sim] [--listen <addr:port>]` exports `/mnt/mig`; `migd --migrate <pid> --to <ip:port> [--fail-before-commit]` pushes one process; `migd --send IP:PORT /client-profile` and `migd --receive IP:PORT /server-profile` are the ARM64 certified identity path.
- `migctl migrate <pid> <target>`, `migctl move <pid> --to <node|auto>`, `migctl drain [--target <node|auto>] [--dry-run]`, `migctl status [<sid>]`, and `migctl ls-targets` select and drive targets. Descriptors carry `node=`, `domain=`, `issuer=`, decimal `serial=`, optional `parent_issuer=`/`parent_serial=`, and `req_groups=` as exact canonical set hex; `--group <decimal GID>` is repeatable. Target policy verifies a fresh canonical `R9CRL\0\0\0` and full-width references.
- Process snapshots are canonical `R9PSNAP\0`: a 64-byte header with version bytes `8..10` reserved zero, data sections, and a mandatory trailing `R9LOGIN\0` identity block (128-byte header plus canonical credential and exact effective set, maximum 197,264 bytes). The one-write snapshot limit is 1,048,552 bytes. Anonymous or missing identity, non-canonical snapshot version/magic, old identity blocks, consumed one-use grants, and closed or revoked SIDs fail closed; target restore rechecks current witness, policy, CRL, membership, and live-login state.
- General `migd --serve/--migrate` uses classic 9P2000 over TCP, not a sealed mesh transport. It requires identity-bearing state, but this page does not describe that general path as sealed. The ARM64 certified Factotum/mesh migration path is separate and narrow.
- The current QEMU migration gates `gates/mig/mig-two-vm-a64.sh` and `gates/mig/mig-two-vm-x64.sh` drive two guests over `#P/cc`, verify `R9DIRTY1`, `R9PSNAP\0`, and the mandatory `R9LOGIN\0` identity block, reject non-canonical snapshot magic/version, and exercise fail-before-commit rollback. Host `tools/mig-verify` covers in-process migration, live swap, CRL rollback, rekeying, and drain. Neither venue is minimega evidence.

```mermaid
flowchart LR
  DA[da01<br/>identity CRL and migration policy]
  FS[fossil01<br/>leases and FIDs]
  V[venti01<br/>capability and capture]
  S[cpu03<br/>source and capture]
  T[cpu04<br/>matching target]
  H[cpu05<br/>healthy drain peer]
  E[term02<br/>Eve or Alice negative targets]
  DA --- S
  DA --- T
  S --- FS
  T --- FS
  S --- V
  T --- V
  S --- H
  E --- S
```

## `mig.c1-live-swap`

**Functional oracle:** Migrate Larry's multithreaded job with Fossil leases and Venti capability in a **≤15 ms specification freeze benchmark**; preserve BLAKE3 state, cause zero third-party lease revokes, and zero Venti reopens. Verify both captured PCAPs and the canonical `R9PSNAP\0`/`R9LOGIN\0` identity-bearing snapshot.

This **proposed flow** checkpoints a live multithreaded digest workload, transfers it, and independently validates network captures at both required points. The functional result does not depend on meeting the freeze benchmark without an approved venue budget.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as cpu03 source
  participant T as cpu04 target
  participant FS as fossil01
  participant V as venti01
  participant P as Both PCAP validators
  Note over R,P: Proposed setup, unexecuted
  R->>S: Start Larry multithreaded BLAKE3 job with Fossil leases and Venti capability
  R->>P: Start mandatory cpu03 and venti01 captures
  S->>FS: Verify active leases and third-party baseline
  S->>V: Open Venti capability and record open count
  Note over R,P: Proposed stimulus and messages
  R->>S: Freeze job and checkpoint threads BLAKE3 state leases and capability
  S->>T: Transfer canonical identity-bearing R9PSNAP and R9LOGIN state
  T->>FS: Rebind only Larry job leases without third-party revokes
  T->>V: Continue existing Venti capability without reopen
  T->>T: Resume all threads and continue BLAKE3 input stream
  R->>P: Stop and verify cpu03 and venti01 PCAPs
  Note over R,P: Proposed assertions
  R->>R: Verify thread and BLAKE3 continuity and correct final digest
  R->>R: Verify canonical snapshot identity block zero third-party revokes and zero Venti reopens
  R->>R: Verify both PCAPs and record freeze duration separately as benchmark
  Note over R,P: Proposed teardown
  R->>S: Preserve checkpoints captures lease and Venti counters
  R->>R: Stop job and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#51-migrationproc); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 789; [mandatory packet-capture checks](../../../minimega-experiments/VERIFICATION.md#5-mandatory-negative-and-adversarial-checks); [QEMU migration gate](../../../../gates/mig/README.md).

## `mig.c2-negative-security`

**Functional oracle:** Reject Eve's target that lacks the required full-width group membership and Alice's foreign-domain target; the source remains untouched. Both halves must be automated.

This **proposed flow** takes source state snapshots before and after each independent rejection so one negative half cannot hide omission of the other.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as Source worker
  participant E as Eve group-mismatch target
  participant A as Alice foreign-domain target
  Note over R,A: Proposed setup, unexecuted
  R->>S: Start migratable worker and snapshot threads memory FIDs and leases
  R->>E: Provision target without required group membership
  R->>A: Provision target in foreign domain
  Note over R,A: Proposed stimulus and messages
  R->>S: Request migration to Eve group-mismatch target
  S->>E: Validate target admission before live swap
  E-->>S: Reject group mismatch
  R->>S: Request migration to Alice foreign-domain target
  S->>A: Validate target domain before live swap
  A-->>S: Reject foreign domain
  R->>S: Snapshot source after both rejected attempts
  Note over R,A: Proposed assertions
  R->>R: Verify both Eve and Alice halves executed and rejected
  R->>R: Verify source threads memory FIDs leases and execution remain untouched
  Note over R,A: Proposed teardown
  R->>S: Preserve both rejection transcripts and before-after snapshots
  R->>R: Stop worker and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#51-migrationproc); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 790.

## `mig.c3-crl-rollback`

**Functional oracle:** Pause immediately before live swap, revoke the worker's full certificate reference in a fresh canonical `R9CRL\0\0\0`, abort with the named CRL status (`RECLAIM_STATUS_ABORTED_CRL`), scrub all staged frames, avoid FID mutations, and thaw the source.

The **proposed flow** inserts a real barrier before ownership transfer and performs the rollback while paused; a pre-migration rejection is not a substitute.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 CRL authority
  participant S as Source worker
  participant T as Target staging area
  participant FS as fossil01 FIDs
  Note over R,FS: Proposed setup, unexecuted
  R->>S: Start worker and record source FID and execution state
  R->>T: Begin pre-copy and install barrier immediately before live swap
  Note over R,FS: Proposed stimulus and messages
  S->>T: Stage authenticated process frames and pause at barrier
  R->>DA: Revoke worker full certificate reference while migration is paused
  DA->>S: Publish fresh canonical R9CRL\0\0\0
  S->>T: Abort staged migration with named CRL status
  T->>T: Scrub every staged frame and migration secret
  S->>FS: Verify no source FID mutation occurred
  S->>S: Thaw original worker and resume execution
  R->>T: Inspect staged buffers and target ownership state
  Note over R,FS: Proposed assertions
  R->>R: Verify paused rollback named CRL status and complete frame scrub
  R->>R: Verify unchanged FIDs no target ownership and source thawed
  Note over R,FS: Proposed teardown
  R->>S: Preserve barrier CRL FID scrub and resume evidence
  R->>R: Stop worker and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#51-migrationproc); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 791.

## `mig.c4-rekey-precopy`

**Functional oracle:** Force two AEAD rekeys during pre-copy, drain retiring tickets before scrub, lazily fault remaining pages, and match the memory digest.

This **proposed flow** requires a real driver that triggers two distinct key generations before final freeze, tracks retiring ticket lifetimes, and faults pages left after pre-copy.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as Source worker
  participant T as Target pre-copy
  participant K as AEAD ticket tracker
  Note over R,K: Proposed setup, unexecuted
  R->>S: Start worker with known mutable memory digest fixture
  R->>K: Record initial AEAD generation and outstanding tickets
  Note over R,K: Proposed stimulus and messages
  S->>T: Begin iterative pre-copy under initial AEAD key
  R->>S: Force first AEAD rekey during pre-copy
  S->>T: Continue pages under new key while retaining retiring tickets
  R->>S: Force second AEAD rekey during pre-copy
  S->>T: Continue pre-copy under third key generation
  K->>K: Drain all retiring tickets before scrubbing old key material
  S->>T: Freeze and transfer remaining state with lazy pages absent
  T->>S: Fault remaining pages lazily after resume
  S-->>T: Return authenticated page contents on demand
  T->>T: Complete workload and compute final memory digest
  Note over R,K: Proposed assertions
  R->>R: Verify exactly two forced rekeys and ticket drain before scrub
  R->>R: Verify lazy faults occurred and final memory digest matches reference
  Note over R,K: Proposed teardown
  R->>K: Preserve key generations ticket lifetimes faults and digests
  R->>R: Scrub migration keys and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#51-migrationproc); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 792.

## `mig.c8-proactive-drain`

**Functional oracle:** Drain eligible compute/inference/r9SL tasks to healthy matching peers selected from canonical full-width descriptors and fresh canonical CRL state, while local private+noswap factotum tasks are refused or skipped.

The **proposed flow** labels each task's eligibility and required peer capabilities before drain, including a negative fixture whose factotum cannot leave the local node.

```mermaid
sequenceDiagram
  participant R as Runner
  participant S as Draining source
  participant H as Healthy matching peers
  participant F as Local private noswap factotum task
  Note over R,F: Proposed setup, unexecuted
  R->>S: Start eligible compute inference and r9SL tasks
  R->>F: Start task bound to local private+noswap factotum
  R->>H: Advertise healthy peers with matching task capabilities and canonical descriptors
  Note over R,F: Proposed stimulus and messages
  R->>S: Request proactive node drain
  S->>H: Match and migrate eligible compute task
  S->>H: Match and migrate eligible inference task
  S->>H: Match and migrate eligible r9SL task
  S->>F: Evaluate local private+noswap constraint
  F-->>S: Refuse or skip migration without violating locality
  H-->>R: Report resumed eligible tasks and peer identities
  S-->>R: Report explicit refused or skipped factotum-bound task
  Note over R,F: Proposed assertions
  R->>R: Verify all three eligible task classes drain to healthy matching peers
  R->>R: Verify descriptor CRL freshness group subset and arch checks drove selection
  R->>R: Verify private+noswap factotum task is not migrated or exposed
  Note over R,F: Proposed teardown
  R->>S: Preserve eligibility decisions peer matches and task results
  R->>R: Stop tasks and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#51-migrationproc); [cluster migration verification plan](../../../r9-m8-cluster-verification-plan.md), line 796; [migctl descriptor and CRL tests](../../../../sys/src/libstd_r9/examples/migctl/tests/drain.rs).

## Benchmarks

Only `mig.c1-live-swap` names a numeric freeze target: **≤15 ms**, retained as a specification benchmark until an approved venue budget says otherwise. Thread/digest continuity, zero third-party revokes, zero Venti reopens, both PCAPs, all negative legs, canonical snapshot identity, rollback/scrubbing, rekey/ticket handling, lazy faults, and drain eligibility remain functional assertions regardless of timing results.
