# `permissions.federation` suite

> **Status:** Planning only; all five flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `R9CRED\0\0` credentials, `R9CRL\0\0\0` revocation, `R9RBAC\0\0` explicit principal mappings, and host federation fixtures as of 2026-12-28.
> **Scope:** Federated identity mapping, partner revocation, domain mismatch, and simultaneous dual-domain mounts.

The proposed subset contains two routed domains and a partner authority. `lab.r9` and `archive.r9` have independent credentials and session state; the diagram shows intended trust and client paths, not current interoperability.

Federated identity is resolved entirely from signed policy: a trusted provider has an explicit slot, group ceiling, allowed permission ceiling, and `PrincipalTable`/`ProjectionTable` rows that map `(provider_slot, origin UID)` to a full-width serving-domain UID and projected group set. Foreign credentials carry full-width canonical `R9IDSET\0` grants; group claims activate only from the effective serving set and remain bounded by the provider ceiling. There is no hash-derived federated UID, high-bit partition, numeric anonymous sentinel, or transient guest principal. The current host fixture exercises registered mapping, absent-row and Tier-0 attenuation, and canonical `R9CRL\0\0\0` revocation; domain rejection and dual mounts remain proposed live flows.

```mermaid
flowchart LR
  P[partner authority<br/>registered and unregistered leaves]
  DA[da01<br/>lab.r9 authority]
  AA[archive authority<br/>archive.r9]
  FS[fossil01<br/>lab.r9 public and federated scopes]
  AF[cpu03<br/>archive.r9 export]
  L[term01<br/>Larry or Alice dual-mount client]
  P --> DA
  DA --> FS
  AA --> AF
  L --> FS
  L --> AF
```

## `perm.federation-registered`

**Functional oracle:** Registered partner Alice resolves through an explicit signed principal row to a full-width serving-domain UID and projected serving groups and accesses only public and authorized federated scopes.

This **proposed flow** compares allowed public/federated access with private-scope denial and records the explicit origin-to-serving mapping and effective groups.

```mermaid
sequenceDiagram
  participant R as Runner
  participant P as Partner authority
  participant DA as lab.r9 authority
  participant A as Partner Alice
  participant FS as lab.r9 Fossil
  Note over R,FS: Proposed setup, unexecuted
  R->>P: Register Alice leaf in partner registry
  R->>DA: Install trusted provider slot ceiling mapping and signed policy
  Note over R,FS: Proposed stimulus and messages
  A->>DA: Present valid canonical partner credential
  DA->>DA: Resolve explicit principal row from provider slot and origin UID
  DA-->>A: Map to explicit full-width serving UID and projected groups
  A->>FS: Read public scope with derived identity
  FS-->>A: Allow public content
  A->>FS: Read and write authorized federated scope
  FS-->>A: Allow federated content for projected member
  A->>FS: Attempt unrelated private and administrative scopes
  FS-->>A: Deny unauthorized scopes
  Note over R,FS: Proposed assertions
  R->>R: Verify explicit full-width mapped UID projected groups and exact allowed scope set
  R->>R: Verify no registered identity escalation beyond federation policy
  Note over R,FS: Proposed teardown
  R->>DA: Preserve identity mapping policy and access audit
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#33-permissionsfederation); [host permission suite](../../../../tools/perm-suites/tests/suite3_federation.rs).

## `perm.federation-unregistered`

**Functional oracle:** A valid but unregistered partner identity has no signed principal row, derives no synthetic caller or guest, and is denied federated ingress. Anonymous or an explicitly configured local guest receives public-only Tier-0 access and lacks stateful and lease privileges. The fixture identity must actually be absent from the registry.

The **proposed flow** proves registry absence before authentication and evaluates the unregistered partner, an explicit local guest, and an anonymous identity separately rather than treating them as aliases.

```mermaid
sequenceDiagram
  participant R as Runner
  participant P as Partner authority
  participant DA as lab.r9 authority
  participant U as Valid unregistered partner
  participant G as Explicit local guest
  participant N as Anonymous client
  participant FS as lab.r9 Fossil
  Note over R,FS: Proposed setup, unexecuted
  R->>P: Confirm fixture identity is absent from partner registry
  R->>DA: Install partner root without registering or mapping that leaf
  Note over R,FS: Proposed stimulus and messages
  U->>DA: Present valid but unregistered partner certificate
  DA-->>U: Deny ingress with no synthetic caller or guest mapping
  G->>FS: Read public scope then attempt private or stateful access
  FS-->>G: Allow public read deny private and stateful privileges
  N->>FS: Connect anonymously and request public stateful and lease operations
  FS-->>N: Apply Tier-0 attenuation and deny stateful and lease privileges
  Note over R,FS: Proposed assertions
  R->>R: Verify registry absence denied ingress and no derived synthetic caller
  R->>R: Verify explicit guest and anonymous are Tier-0 public-only
  Note over R,FS: Proposed teardown
  R->>P: Preserve registry proof identity mappings and access results
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#33-permissionsfederation); [host permission suite](../../../../tools/perm-suites/tests/suite3_federation.rs); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 324-332.

## `perm.federation-revocation`

**Functional oracle:** A FROST-signed canonical `R9CRL\0\0\0` partner CRL rejects the revoked leaf at ingress and on an active capability.

This **proposed flow** establishes a live capability before revocation, then tests both that existing capability and a fresh ingress attempt after the canonical mirror is verified and hot-reloaded.

```mermaid
sequenceDiagram
  participant R as Runner
  participant P as Partner FROST operators
  participant DA as lab.r9 authority
  participant A as Partner Alice
  participant FS as lab.r9 Fossil
  Note over R,FS: Proposed setup, unexecuted
  R->>P: Register Alice and establish FROST signing threshold
  A->>DA: Authenticate and obtain active federated capability
  A->>FS: Exercise capability before revocation
  FS-->>A: Allow initially authorized operation
  Note over R,FS: Proposed stimulus and messages
  P->>DA: Publish FROST-signed canonical R9CRL\0\0\0 revoking Alice leaf
  DA->>FS: Verify mirror then hot-reload fresh partner revocation state
  A->>FS: Use already-active capability
  FS-->>A: Reject revoked active capability
  A->>DA: Attempt fresh ingress with revoked leaf
  DA-->>A: Reject revoked certificate at ingress
  Note over R,FS: Proposed assertions
  R->>R: Verify valid FROST CRL signature domain sequence freshness and both rejection paths
  R->>R: Verify no operation succeeds after revocation
  Note over R,FS: Proposed teardown
  R->>DA: Preserve CRL capability and ingress audit evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#33-permissionsfederation); [host permission suite](../../../../tools/perm-suites/tests/suite3_federation.rs).

## `perm.domain-reject`

**Functional oracle:** An `archive.r9` certificate presented to `lab.r9` aborts with `DomainMismatch` and derives no session keys.

The **proposed flow** instruments key derivation as an explicit assertion; an aborted TCP connection alone is insufficient.

```mermaid
sequenceDiagram
  participant R as Runner
  participant AA as archive.r9 authority
  participant DA as lab.r9 authority
  participant C as Cross-domain client
  Note over R,C: Proposed setup, unexecuted
  R->>AA: Issue valid archive.r9 canonical credential
  R->>DA: Configure lab.r9 ingress and key-derivation audit
  Note over R,C: Proposed stimulus and messages
  C->>DA: Begin Noise ingress with archive.r9 credential
  DA->>DA: Compare credential domain with lab.r9
  DA-->>C: Abort with DomainMismatch
  C--xDA: Attempt to continue handshake or derive session
  R->>DA: Inspect handshake and key-derivation records
  DA-->>R: Report abort and zero derived session keys
  Note over R,C: Proposed assertions
  R->>R: Verify DomainMismatch and no session secret or usable channel
  Note over R,C: Proposed teardown
  R->>DA: Preserve handshake transcript and zero-key evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#33-permissionsfederation); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 351-358.

## `perm.domain-dual-mount`

**Functional oracle:** Larry maintains simultaneous `lab.r9` and `archive.r9` mounts with independent canonical factotum profiles/credentials, distinct session secrets, and no key crosstalk. Routes are explicitly provisioned.

This **proposed flow** alternates operations across two live mounts and compares credential/key identifiers without exposing secret material in retained artifacts.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as lab.r9 authority
  participant AA as archive.r9 authority
  participant L as Larry term01
  participant FS as lab.r9 export
  participant AF as archive.r9 export
  Note over R,AF: Proposed setup, unexecuted
  R->>DA: Provision lab.r9 credential and working route
  R->>AA: Provision independent archive.r9 credential and working route
  R->>L: Load separate canonical protected profiles into factotum
  Note over R,AF: Proposed stimulus and messages
  L->>DA: Authenticate lab.r9 session
  L->>AA: Authenticate archive.r9 session
  L->>FS: Mount and read lab-only object
  FS-->>L: Return lab content on lab session
  L->>AF: Mount and read archive-only object
  AF-->>L: Return archive content on archive session
  L->>FS: Repeat lab read while archive mount remains active
  L->>AF: Repeat archive read while lab mount remains active
  R->>L: Compare credential handles session key IDs and mount channels
  Note over R,AF: Proposed assertions
  R->>R: Verify both mounts simultaneous and routes functional
  R->>R: Verify independent factotum profiles distinct secrets and no crosstalk
  Note over R,AF: Proposed teardown
  R->>L: Preserve non-secret key identifiers transcripts and mount results
  R->>R: Unmount and remove isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#33-permissionsfederation); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 360-367.

## Benchmarks

This suite has no blocking performance targets. Handshake or revocation timings may be collected as separate benchmarks but cannot substitute for identity, key, or ACL assertions.
