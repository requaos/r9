# `permissions.sharing` suite

> **Status:** Planning only; all five flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `R9RBAC\0\0` policy, `R9US` directory, `R9CRED\0\0` credentials, `R9CRL\0\0\0` revocation, and host permission fixtures as of 2026-12-28.
> **Scope:** Pair and team sharing, live RBAC reload, group leadership, and the dynamic Larry/Moe group.

The proposed subset uses the domain authority and Fossil, with Larry, Curly, Moe, and Eve represented by separate guest identities on compute/terminal nodes. Arrows indicate authenticated 9P/policy interactions; native minimega `cc` is the host-to-guest control path in every sequence.

Current host permission fixtures compile canonical `R9RBAC\0\0` images from `mesh.rbac.*` source against a verified `R9US` serving directory, sign them with the canonical encoder, and use canonical `R9MC`/`R9CRED\0\0` credentials and `R9CRL\0\0\0` lists. Membership tokens are full-width decimal UIDs and GIDs or verified directory labels. Live policy mutation uses `domctl rbac` mutation subcommands or `/adm/ctl` `rbac-reload <path>` with sibling `users` and `users.sig`. The current host suite covers pair sharing, explicit team deny, and live policy reload; group leadership and dynamic group scenarios remain proposed live flows.

```mermaid
flowchart LR
  DA[da01<br/>certificates and signed RBAC]
  FS[fossil01<br/>ACL-protected objects]
  L[cpu01<br/>Larry]
  C[term01<br/>Curly]
  M[cpu02<br/>Moe]
  E[term02<br/>Eve]
  DA --> FS
  L --> FS
  C --> FS
  M --> FS
  E --> FS
```

## `perm.pair-share`

**Functional oracle:** Larry reads and writes owner content; Curly reads but cannot write the `pair_ab` group's shared object; Moe and Eve cannot traverse or read it; unauthorized metadata does not leak.

This **proposed flow** checks both allowed and denied operations on the same fixture, including traversal and metadata responses rather than only final file content.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01
  participant FS as fossil01
  participant L as Larry
  participant C as Curly
  participant X as Moe and Eve
  Note over R,X: Proposed setup, unexecuted
  R->>DA: Provision identities and pair_ab group membership through signed policy
  R->>FS: Create owner fixture with Larry and Curly read sharing
  Note over R,X: Proposed stimulus and messages
  L->>FS: Read then write owner content
  FS-->>L: Return original then updated content
  C->>FS: Walk read and attempt write to pair_ab
  FS-->>C: Allow walk and read then deny write
  X->>FS: Attempt walk read stat and metadata enumeration
  FS-->>X: Fail closed without object metadata
  L->>FS: Re-read updated object
  FS-->>L: Return coherent owner content
  Note over R,X: Proposed assertions
  R->>R: Check owner read write Curly read-only and both outsiders denied
  R->>R: Check denial responses contain no unauthorized metadata
  Note over R,X: Proposed teardown
  R->>FS: Collect ACL responses and logs then remove run fixtures
  R->>R: Destroy only the run namespace and disks
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#31-permissionssharing); [host permission suite](../../../../tools/perm-suites/tests/suite1_sharing.rs); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 279-299.

## `perm.team-explicit-deny`

**Functional oracle:** Larry and Moe write team objects; Curly inherits read but an explicit principal deny overrides inherited write; Eve is excluded. This is the only accepted team-write variant.

The **proposed flow** applies inherited group access and principal-specific denial separately, so an implementation cannot pass by omitting either rule.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01
  participant FS as fossil01
  participant L as Larry
  participant M as Moe
  participant C as Curly
  participant E as Eve
  Note over R,E: Proposed setup, unexecuted
  R->>DA: Issue team membership and signed explicit-deny policy
  R->>FS: Create team object with inherited write and Curly principal deny
  Note over R,E: Proposed stimulus and messages
  L->>FS: Write Larry team content
  M->>FS: Write Moe team content
  FS-->>L: Confirm Larry write
  FS-->>M: Confirm Moe write
  C->>FS: Read object then attempt inherited team write
  FS-->>C: Allow read and deny write by explicit principal rule
  E->>FS: Attempt walk read and write
  FS-->>E: Deny all team-object access
  Note over R,E: Proposed assertions
  R->>R: Verify both writers Curly read plus deny and Eve exclusion
  R->>R: Verify no symmetric Curly-write rule was used
  Note over R,E: Proposed teardown
  R->>FS: Preserve policy and operation evidence then delete fixtures
  R->>R: Clean isolated namespace and writable disks
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#31-permissionssharing); [host permission suite](../../../../tools/perm-suites/tests/suite1_sharing.rs).

## `perm.rbac-reload`

**Functional oracle:** Signed canonical policy sequence numbers increase; an already-open fid fails after demotion and works after promotion without reconnect.

This **proposed flow** retains one fid and one transport across two signed policy transitions. Reconnecting would invalidate the test. Each image is a canonical `R9RBAC\0\0` file with sibling verified `users` and `users.sig`.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01
  participant FS as fossil01
  participant C as Curly
  Note over R,C: Proposed setup, unexecuted
  R->>DA: Publish signed canonical policy sequence N granting Curly read
  C->>FS: Connect and open body fid under sequence N
  FS-->>C: Return readable open fid
  Note over R,C: Proposed stimulus and messages
  R->>DA: Sign and publish demotion at sequence N plus 1
  DA->>FS: Hot-reload higher policy sequence with verified directory
  C->>FS: Read using the already-open fid
  FS-->>C: Deny after demotion without reconnect
  R->>DA: Sign and publish promotion at sequence N plus 2
  DA->>FS: Hot-reload higher policy sequence with verified directory
  C->>FS: Read again on the same fid and transport
  FS-->>C: Return content after promotion
  Note over R,C: Proposed assertions
  R->>R: Verify N to N plus 1 to N plus 2 monotonic signed reload
  R->>R: Verify deny then allow on unchanged fid and connection
  Note over R,C: Proposed teardown
  R->>FS: Capture policy versions fid results and logs
  R->>R: Remove fixtures and isolated run resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#31-permissionssharing); [host permission suite](../../../../tools/perm-suites/tests/suite1_sharing.rs).

## `perm.group-leadership-rbac`

**Functional oracle:** A principal holding a signed leadership/admin role performs an RBAC group/policy mutation; a non-leader receives `Eperm`. Neither an unsigned `/adm/users` file nor the literal error `not group leader` is required.

The **proposed flow** submits equivalent mutations with leader and non-leader credentials and checks the signed policy result, not an administrative file interface.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01
  participant L as Group leader
  participant N as Non-leader
  participant FS as fossil01
  Note over R,FS: Proposed setup, unexecuted
  R->>DA: Provision leader and non-leader with signed RBAC policy
  R->>FS: Establish target group and record policy epoch
  Note over R,FS: Proposed stimulus and messages
  L->>DA: Submit signed group and policy mutation through domctl rbac
  DA->>FS: Validate leader role and publish new signed sequence
  FS-->>L: Confirm authorized mutation
  N->>DA: Submit signed mutation with non-leader identity
  DA-->>N: Reject with Eperm
  N->>FS: Attempt direct policy application
  FS-->>N: Reject unauthorized mutation
  Note over R,FS: Proposed assertions
  R->>R: Verify leader mutation and unchanged non-leader policy state
  R->>R: Verify Eperm and absence of unsigned adm users dependency
  Note over R,FS: Proposed teardown
  R->>DA: Preserve signed requests responses and policy epochs
  R->>R: Remove run identities fixtures and namespace
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#31-permissionssharing); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 262-270.

## `perm.dynamic-group-pair-lm`

**Functional oracle:** The domain authority provisions replacement Larry/Moe canonical credentials carrying the new `pair_lm` group/GID, publishes a signed membership update, and revokes the old full certificate references in a canonical `R9CRL\0\0\0`, granting Moe without Curly or a Fossil restart. `pair_ab` remains separate.

This **proposed flow** records Fossil's process/session identity before and after the update and tests old and replacement certificate references as well as Curly's exclusion.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01
  participant FS as fossil01
  participant L as Replacement Larry
  participant M as Replacement Moe
  participant C as Curly
  Note over R,C: Proposed setup, unexecuted
  R->>DA: Create pair_lm full-width group while preserving pair_ab
  R->>FS: Record storage process identity and initial ACL fixture
  Note over R,C: Proposed stimulus and messages
  DA->>L: Issue replacement Larry credential and group grant
  DA->>M: Issue replacement Moe credential and group grant
  DA->>DA: Revoke old Larry and Moe full certificate references
  L->>FS: Authenticate and access pair_lm object
  M->>FS: Authenticate and access pair_lm object
  FS-->>L: Grant replacement Larry
  FS-->>M: Grant replacement Moe
  C->>FS: Attempt pair_lm walk and read
  FS-->>C: Deny because Curly is not a member
  R->>FS: Retry revoked old references and inspect pair_ab
  FS-->>R: Reject old references and preserve pair_ab behavior
  Note over R,C: Proposed assertions
  R->>R: Verify pair_lm grants revocation Curly denial and pair_ab stability
  R->>R: Verify Fossil process identity never restarted
  Note over R,C: Proposed teardown
  R->>DA: Collect credentials CRL policy and access evidence
  R->>R: Remove run fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#31-permissionssharing); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 301-313.

## Benchmarks

This suite defines functional assertions only. Access latency or policy-reload timing may be measured later, but no such measurement is a functional prerequisite in this baseline.
