# `domctl-rbac` suite

> **Status:** Planning only; all seven flows are proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** The seven current compound host-test scenarios, converted to live minimega designs without dropping their internal assertions. Older prose counts of six are not used.

The proposed subset uses `domctl` CLI clients, a signed-policy authority, and Fossil/exported scopes with open stateful and `QTLEASED` handles. The diagram shows policy publication and affected-client evaluation paths.

```mermaid
flowchart LR
  CLI[term01<br/>domctl CLI publications]
  DA[da01<br/>signed RBAC policy and epochs]
  FS[fossil01<br/>affected scopes and open handles]
  A[cpu01<br/>affected stateful and QTLEASED client]
  U[cpu02<br/>unrelated control client]
  P[cpu03<br/>federated provider ceiling]
  CLI --> DA
  P --> DA
  DA --> FS
  FS --> A
  FS --> U
```

## `rbac.cst-mutation`

**Functional oracle:** Lossless edits preserve comments, signed policy round-trips, guardrails/provider rules hold, affected epochs advance, and stale policy is rejected.

This **proposed flow** compares comments and CST layout around the intended mutation, then tests current and stale signed policies against guardrail and provider constraints.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C as domctl CLI
  participant DA as da01 policy authority
  participant FS as fossil01 scopes
  Note over R,FS: Proposed setup, unexecuted
  R->>C: Load commented CST policy and record original text
  R->>DA: Establish signing key provider rules and initial epochs
  Note over R,FS: Proposed stimulus and messages
  C->>C: Apply lossless mutation while preserving comments
  C->>DA: Publish signed policy and round-trip parse and emit
  DA->>FS: Advance only affected scope epochs
  C->>DA: Attempt guardrail and provider-ceiling violations
  DA-->>C: Enforce guardrails and provider rules
  C->>FS: Present stale signed policy sequence
  FS-->>C: Reject stale policy
  Note over R,FS: Proposed assertions
  R->>R: Verify comments lossless round-trip and valid signature
  R->>R: Verify guardrails provider rules affected epochs and stale rejection
  Note over R,FS: Proposed teardown
  R->>DA: Preserve CST diffs signatures epochs and denial evidence
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 160-245.

## `rbac.atomic-publish`

**Functional oracle:** Two CLI publications preserve comments and produce verified policy sequences 1 then 2 atomically.

The **proposed flow** observes the policy store during both publications to ensure no partial intermediate policy is visible.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C1 as First domctl CLI
  participant C2 as Second domctl CLI
  participant DA as da01 atomic policy store
  Note over R,DA: Proposed setup, unexecuted
  R->>DA: Initialize empty signed policy and comment-preserving fixtures
  Note over R,DA: Proposed stimulus and messages
  C1->>DA: Publish first commented policy atomically
  DA-->>C1: Commit verified sequence 1
  R->>DA: Read sequence 1 signature comments and complete policy
  C2->>DA: Publish second commented policy atomically
  DA-->>C2: Commit verified sequence 2
  R->>DA: Read sequence 2 signature comments and complete policy
  Note over R,DA: Proposed assertions
  R->>R: Verify exact ordered sequences 1 then 2 and both signatures
  R->>R: Verify comments preserved and no partial publication visible
  Note over R,DA: Proposed teardown
  R->>DA: Preserve atomicity observations policy text and signatures
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 247-320.

## `rbac.dag-cycle`

**Functional oracle:** Cyclic role includes fail with `CyclicRoleHierarchy`.

This **proposed flow** constructs a cycle through multiple includes and verifies that publication fails without replacing the last valid policy.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C as domctl CLI
  participant DA as da01 policy validator
  Note over R,DA: Proposed setup, unexecuted
  R->>DA: Install valid acyclic baseline and record policy sequence
  Note over R,DA: Proposed stimulus and messages
  C->>DA: Submit role includes forming a directed cycle
  DA->>DA: Traverse role DAG and detect cycle
  DA-->>C: Reject with CyclicRoleHierarchy
  R->>DA: Read active policy and sequence after rejection
  DA-->>R: Return unchanged valid baseline
  Note over R,DA: Proposed assertions
  R->>R: Verify exact CyclicRoleHierarchy error and no cyclic activation
  Note over R,DA: Proposed teardown
  R->>DA: Preserve rejected policy diagnostic and baseline identity
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 322-333.

## `rbac.stacked-inheritance`

**Functional oracle:** Inherited grants, child narrowing, guardrail deny, and replacement scope semantics evaluate correctly.

The **proposed flow** evaluates four separate access cases against a parent/child role stack and then replaces the child scope to distinguish replacement from accumulation.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 policy authority
  participant U as Scoped user
  participant FS as fossil01 scope evaluator
  Note over R,FS: Proposed setup, unexecuted
  R->>DA: Publish parent grants child narrowing guardrail and replacement scopes
  Note over R,FS: Proposed stimulus and messages
  U->>FS: Request operation allowed only by inherited parent grant
  FS-->>U: Allow inherited grant
  U->>FS: Request parent operation removed by child narrowing
  FS-->>U: Deny narrowed operation
  U->>FS: Request otherwise allowed operation blocked by guardrail
  FS-->>U: Deny by guardrail
  R->>DA: Replace child scope definition
  U->>FS: Request old replaced scope and new replacement scope
  FS-->>U: Deny old scope and evaluate new scope only
  Note over R,FS: Proposed assertions
  R->>R: Verify inherited grant child narrowing guardrail deny and replacement semantics
  Note over R,FS: Proposed teardown
  R->>DA: Preserve role stack requests and per-case decisions
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 335-359.

## `rbac.precedence-provider-ceiling`

**Functional oracle:** User allow/deny precedence holds and no direct allow escapes a federated provider ceiling.

The **proposed flow** tests conflicting user rules and then combines an explicit direct allow with a restrictive provider ceiling.

```mermaid
sequenceDiagram
  participant R as Runner
  participant P as Federated provider
  participant DA as da01 local policy
  participant U as User
  participant FS as fossil01 evaluator
  Note over R,FS: Proposed setup, unexecuted
  R->>P: Set federated provider ceiling
  R->>DA: Configure conflicting user allow and deny plus direct allow
  Note over R,FS: Proposed stimulus and messages
  U->>FS: Evaluate user allow and deny precedence fixture
  FS-->>U: Apply specified user precedence
  U->>FS: Use direct local allow within provider ceiling
  FS-->>U: Allow only operation permitted by ceiling
  U->>FS: Use direct local allow beyond provider ceiling
  FS-->>U: Deny despite direct allow
  Note over R,FS: Proposed assertions
  R->>R: Verify user allow deny precedence and within-ceiling behavior
  R->>R: Verify no direct allow escapes federated provider ceiling
  Note over R,FS: Proposed teardown
  R->>P: Preserve provider ceiling local rules and access decisions
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 361-404.

## `rbac.live-member-drop`

**Functional oracle:** Member removal fences only affected open stateful handles and revokes only affected `QTLEASED` clients.

The **proposed flow** keeps affected and unrelated handles/clients open during one membership update and compares their post-update state.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 membership authority
  participant FS as fossil01 handle manager
  participant A as Affected client
  participant U as Unrelated client
  Note over R,U: Proposed setup, unexecuted
  A->>FS: Open affected stateful handle and QTLEASED lease
  U->>FS: Open unrelated stateful handle and QTLEASED lease
  Note over R,U: Proposed stimulus and messages
  R->>DA: Remove member from affected group
  DA->>FS: Publish live member removal
  FS->>A: Fence affected open stateful handle
  FS->>A: Revoke affected QTLEASED client
  A--xFS: Attempt affected handle and lease operations
  U->>FS: Use unrelated stateful handle and QTLEASED lease
  FS-->>U: Preserve unrelated operations
  Note over R,U: Proposed assertions
  R->>R: Verify only affected handles fenced and only affected leases revoked
  R->>R: Verify unrelated client continuity and affected fail closed
  Note over R,U: Proposed teardown
  R->>FS: Preserve per-handle per-client fencing and revocation evidence
  R->>R: Close handles and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), lines 406-459.

## `rbac.stateless-epoch`

**Functional oracle:** A scope epoch bump revokes only the affected immutable subtree; unrelated scopes remain valid.

The **proposed flow** creates immutable capabilities in two subtrees, advances one scope epoch, and compares both capability paths.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 epoch authority
  participant FS as fossil01 immutable scopes
  participant A as Affected-scope client
  participant U as Unrelated-scope client
  Note over R,U: Proposed setup, unexecuted
  A->>FS: Obtain immutable capability in affected subtree
  U->>FS: Obtain immutable capability in unrelated subtree
  R->>FS: Record both scope epochs and capability identities
  Note over R,U: Proposed stimulus and messages
  R->>DA: Bump only affected scope epoch
  DA->>FS: Publish new affected epoch
  A->>FS: Use old immutable subtree capability
  FS-->>A: Revoke affected immutable subtree
  U->>FS: Use unrelated immutable capability
  FS-->>U: Preserve unrelated scope access
  R->>FS: Compare affected and unrelated epoch state
  Note over R,U: Proposed assertions
  R->>R: Verify affected immutable subtree revoked by epoch bump
  R->>R: Verify unrelated scope epoch and capability remain valid
  Note over R,U: Proposed teardown
  R->>FS: Preserve epochs capability identities and access verdicts
  R->>R: Remove policies and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#7-domctl-rbac); [`rbac_domctl_gates.rs`](../../../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), starting at line 461.

## Benchmarks

This suite defines functional policy, epoch, and handle semantics only. Publication or revocation latency may be measured separately but is not a functional oracle here.
