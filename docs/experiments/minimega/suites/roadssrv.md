# `roadssrv` suite

> **Status:** Planning only; all three flows are proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** The three compound roadssrv test functions. The source's prose claim of five gates does not create additional IDs.

The proposed subset uses two independent FROST operators, the roads service, and user/node clients. Service records and pending/issued serial state are inspected directly; arrows show ceremony and issuance messages.

```mermaid
flowchart LR
  O1[term01<br/>FROST operator 1]
  O2[term02<br/>FROST operator 2 and cheater fixture]
  RS[cpu01<br/>roadssrv threshold service]
  U[cpu02<br/>standard user leaf]
  N[cpu03<br/>NODE and Noise PoP client]
  DB[fossil01<br/>service records tickets and serials]
  O1 --> RS
  O2 --> RS
  RS --> DB
  U --> RS
  N --> RS
```

## `roads.frost-user-service`

**Functional oracle:** Two operators complete FROST 2-of-2 ceremonies for a standard-Ed25519 user leaf without AUTHORITY and a verified 256-byte service record preserving its endpoint.

This **proposed flow** performs both ceremonies with both operators and verifies the resulting user key/certificate and exact service-record bytes.

```mermaid
sequenceDiagram
  participant R as Runner
  participant O1 as FROST operator 1
  participant O2 as FROST operator 2
  participant RS as roadssrv
  participant U as Standard user leaf
  participant DB as Service record store
  Note over R,DB: Proposed setup, unexecuted
  R->>O1: Initialize operator 1 FROST share
  R->>O2: Initialize operator 2 FROST share
  R->>U: Request standard Ed25519 user leaf without AUTHORITY
  R->>DB: Prepare service record with known endpoint
  Note over R,DB: Proposed stimulus and messages
  U->>RS: Submit user-leaf issuance request
  O1->>RS: Contribute round-one and round-two user ceremony shares
  O2->>RS: Contribute round-one and round-two user ceremony shares
  RS-->>U: Issue standard Ed25519 leaf without AUTHORITY
  RS->>O1: Begin 2-of-2 service-record signature ceremony
  RS->>O2: Begin 2-of-2 service-record signature ceremony
  O1->>RS: Return service-record signature share
  O2->>RS: Return service-record signature share
  RS->>DB: Publish verified 256-byte service record with original endpoint
  Note over R,DB: Proposed assertions
  R->>R: Verify both operators required and standard user lacks AUTHORITY
  R->>R: Verify exact 256-byte record signature and preserved endpoint
  Note over R,DB: Proposed teardown
  R->>DB: Preserve ceremonies certificate record length and endpoint evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1496-1657.

## `roads.flat-leaf-cheater`

**Functional oracle:** Reject AUTHORITY on a roads leaf, accept valid NODE, and identify operator 2 when it submits a reused/corrupt share.

The **proposed flow** separates role-validation cases from the threshold-cheater case and requires the attribution to name operator 2, not merely report ceremony failure.

```mermaid
sequenceDiagram
  participant R as Runner
  participant O1 as Honest operator 1
  participant O2 as Cheating operator 2
  participant RS as roadssrv
  participant N as Valid NODE leaf
  Note over R,N: Proposed setup, unexecuted
  R->>RS: Configure flat roads-leaf role rules and FROST cheater detection
  R->>N: Prepare valid NODE request and invalid AUTHORITY request
  Note over R,N: Proposed stimulus and messages
  N->>RS: Request roads leaf with AUTHORITY
  RS-->>N: Reject forbidden AUTHORITY role
  N->>RS: Request valid NODE roads leaf
  O1->>RS: Submit valid NODE ceremony share
  O2->>RS: Submit valid NODE ceremony share
  RS-->>N: Accept and issue valid NODE leaf
  N->>RS: Begin separate cheater-detection ceremony
  O1->>RS: Submit honest fresh share
  O2->>RS: Submit reused or corrupt share
  RS->>RS: Identify operator 2 as cheating participant
  RS-->>R: Abort ceremony with operator 2 attribution
  Note over R,N: Proposed assertions
  R->>R: Verify AUTHORITY rejection valid NODE acceptance and operator 2 identification
  R->>R: Verify corrupt ceremony does not issue a valid leaf
  Note over R,N: Proposed teardown
  R->>RS: Preserve role decisions shares and cheater attribution
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1659-1755.

## `roads.pop-pairwise-lifecycle`

**Functional oracle:** Reject ticket replay, require Noise PoP before pairwise issuance, expire only squatted pending serials, and revoke master plus both pairwise serials for a UID.

This **proposed flow** covers all four lifecycle phases and uses active/non-squatted pending serials as controls during expiry.

```mermaid
sequenceDiagram
  participant R as Runner
  participant N as NODE client
  participant RS as roadssrv
  participant DB as Ticket and serial store
  Note over R,DB: Proposed setup, unexecuted
  R->>DB: Create single-use ticket master UID two pairwise targets and pending serial fixtures
  R->>N: Establish master identity and Noise PoP keys
  Note over R,DB: Proposed stimulus and messages
  N->>RS: Redeem valid ticket for initial operation
  RS-->>N: Accept first ticket use
  N->>RS: Replay same ticket
  RS-->>N: Reject ticket replay
  N->>RS: Request pairwise certificate before Noise PoP
  RS-->>N: Deny issuance until PoP
  N->>RS: Complete Noise proof of possession
  N->>RS: Request two pairwise certificates with valid PoP
  RS->>DB: Issue pairwise serials one and two for UID
  R->>RS: Advance expiry for squatted and active pending serials
  RS->>DB: Expire only squatted pending serials
  R->>RS: Revoke master certificate for UID
  RS->>DB: Revoke master and both pairwise serials
  N--xRS: Attempt master and both pairwise sessions
  Note over R,DB: Proposed assertions
  R->>R: Verify replay rejection and no pairwise issuance before Noise PoP
  R->>R: Verify only squatted pending serials expired
  R->>R: Verify master plus both pairwise serials revoked for UID
  Note over R,DB: Proposed teardown
  R->>DB: Preserve ticket PoP issuance expiry and complete revocation evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1757-1845.

## Benchmarks

This suite defines cryptographic and lifecycle assertions only. Ceremony latency or revocation timing may be measured separately and cannot replace role, attribution, PoP, expiry, or serial-revocation checks.
