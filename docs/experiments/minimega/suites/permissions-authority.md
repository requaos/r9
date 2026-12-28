# `permissions.authority` suite

> **Status:** Planning only; all three flows are proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** Delegated certificate issuance, authority non-escalation, and emergency ancestral revocation.

The proposed subset keeps the root key offline at the domain authority, gives Dan only delegated authority, and uses Fossil as the validating service. An unrelated client/session remains active as a revocation control.

```mermaid
flowchart LR
  ROOT[da01<br/>offline root and revocation]
  DAN[cpu01<br/>Dan delegated authority]
  W[cpu02<br/>worker99]
  M[term02<br/>Moe counterfeit issuer]
  FS[fossil01<br/>chain validation and sessions]
  U[term01<br/>unrelated control session]
  ROOT --> DAN
  DAN --> W
  M --> FS
  W --> FS
  DAN --> FS
  U --> FS
```

## `perm.authority-sub-issue`

**Functional oracle:** Dan issues `worker99` without the root key; Fossil validates worker→Dan→root and grants only delegated identity/groups.

This **proposed flow** audits root-key use during issuance and tests both delegated and non-delegated groups after the chain validates.

```mermaid
sequenceDiagram
  participant R as Runner
  participant Root as da01 offline root
  participant D as Dan delegated authority
  participant W as worker99
  participant FS as fossil01
  Note over R,FS: Proposed setup, unexecuted
  R->>Root: Delegate constrained AUTHORITY to Dan and remove root-key access
  R->>D: Record available key handles before issuance
  Note over R,FS: Proposed stimulus and messages
  D->>D: Issue worker99 leaf using Dan key without root key
  D->>W: Deliver worker to Dan to root certificate chain
  W->>FS: Authenticate with delegated chain
  FS->>FS: Validate worker99 to Dan to root and delegation constraints
  FS-->>W: Grant delegated worker identity and groups
  W->>FS: Access delegated scope then attempt undelegated identity or group
  FS-->>W: Allow delegated scope and deny escalation
  R->>D: Audit issuance key handles and root-key use
  Note over R,FS: Proposed assertions
  R->>R: Verify valid chain no root-key use and exact delegated grants
  R->>R: Verify undelegated identity and groups remain denied
  Note over R,FS: Proposed teardown
  R->>FS: Preserve chain validation policy and key-use audit
  R->>R: Remove identities fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#36-permissionsauthority); `docs/r9-mesh-permissions-and-test-plan.md:414-424`.

## `perm.authority-non-escalation`

**Functional oracle:** Moe's counterfeit certificate for Eve fails `MissingRequiredRole(AUTHORITY)` and the connection drops.

The **proposed flow** checks the named authorization failure and confirms that no authenticated session survives the drop.

```mermaid
sequenceDiagram
  participant R as Runner
  participant M as Moe
  participant FS as fossil01
  participant E as Eve identity fixture
  Note over R,E: Proposed setup, unexecuted
  R->>M: Provide non-authority key and Eve identity material without AUTHORITY
  R->>FS: Configure chain validation and session audit
  Note over R,E: Proposed stimulus and messages
  M->>FS: Present counterfeit Eve certificate signed by Moe
  FS->>FS: Validate required AUTHORITY role in issuer chain
  FS-->>M: Fail MissingRequiredRole AUTHORITY
  FS->>M: Drop connection without establishing Eve session
  M--xFS: Attempt operation on rejected connection
  R->>FS: Inspect authentication and session tables
  FS-->>R: Report no Eve session or derived authorization
  Note over R,E: Proposed assertions
  R->>R: Verify exact MissingRequiredRole failure and dropped connection
  R->>R: Verify no counterfeit Eve identity or session was established
  Note over R,E: Proposed teardown
  R->>FS: Preserve validation error transcript and session audit
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#36-permissionsauthority); `docs/r9-mesh-permissions-and-test-plan.md:426-434`.

## `perm.authority-emergency-revoke`

**Functional oracle:** Revoking Dan denies Dan and subordinate worker sessions in O(1), without restarting storage or tearing down unrelated transports.

This **proposed flow** records process and transport identities before revocation. O(1) refers to the indexed revocation lookup/state transition, not a portable wall-clock benchmark.

```mermaid
sequenceDiagram
  participant R as Runner
  participant Root as da01 revocation authority
  participant D as Dan session
  participant W as worker99 session
  participant U as Unrelated session
  participant FS as fossil01
  Note over R,FS: Proposed setup, unexecuted
  R->>D: Establish live Dan session
  R->>W: Establish live subordinate worker99 session
  R->>U: Establish unrelated control transport
  R->>FS: Record storage process and all transport identities
  Note over R,FS: Proposed stimulus and messages
  Root->>FS: Publish emergency revocation for Dan
  FS->>FS: Apply O(1) ancestral revocation to Dan and subordinates
  D->>FS: Attempt operation on existing session
  FS-->>D: Deny revoked ancestor
  W->>FS: Attempt operation on existing subordinate session
  FS-->>W: Deny inherited revocation
  U->>FS: Operation on unrelated transport
  FS-->>U: Allow unrelated operation
  R->>FS: Compare storage process and unrelated transport identity
  Note over R,FS: Proposed assertions
  R->>R: Verify Dan and worker denied through O(1) revocation path
  R->>R: Verify no storage restart and unrelated transport continuity
  Note over R,FS: Proposed teardown
  R->>FS: Preserve revocation lookup process and transport evidence
  R->>R: Remove sessions fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#36-permissionsauthority); `docs/r9-mesh-permissions-and-test-plan.md:436-447`.

## Benchmarks

The O(1) revocation requirement is an algorithmic/state-index assertion. Any measured revocation latency is a separate benchmark and does not replace the functional checks.
