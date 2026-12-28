# `roadssrv` suite

> **Status:** Planning only; all three flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `R9MC`/`R9CRED\0\0` credentials, `R9CRL\0\0\0` revocation, `R9RBAC\0\0` provider policy, `R9RSVC\0\0` service records, `R9POP\0\0\0` activation proofs, and current `roadssrv` host fixtures as of 2026-12-28.
> **Scope:** The three compound `roadssrv` test functions. The source's prose claim of five gates does not create additional IDs.

The proposed subset uses two independent FROST operators, the roads service, and user/node clients. Service records and pending/issued serial state are inspected directly; arrows show ceremony and issuance messages.

Canonical Roads records are flat leaves: 256-byte `R9MC` certificates inside `R9CRED\0\0`, full-width canonical `R9IDSET\0` group sets, and no `AUTHORITY` leaf. The FROST threshold coordinator produces standard 64-byte Ed25519 signatures under `r9 mesh cert\0` and `r9 mesh crl\0` for credentials and CRLs; host gates cover 2-of-3 and 3-of-5 quorums, and a single-operator Ed25519 backend also exists. The signed service record is `R9RSVC\0\0`: a 192-byte signed header, one canonical `R9IDSET\0` required-groups frame, and a 64-byte signature under `r9 roads svc sig\0` (variable length, at least 288 bytes). The activation proof `R9POP\0\0\0` is 100 bytes carrying domain, issuer, full-width serial and UID, handshake epoch, node ID, and a 20-byte key proof tag. The threshold coordinator's signed ceremony targets are credentials and CRLs; the host fixture signs `R9RSVC\0\0` with the authority Ed25519 backend.

```mermaid
flowchart LR
  O1[term01<br/>FROST operator 1]
  O2[term02<br/>FROST operator 2 and cheater fixture]
  RS[cpu01<br/>roadssrv threshold service]
  U[cpu02<br/>standard user leaf]
  N[cpu03<br/>NODE and activation proof client]
  DB[fossil01<br/>service records tickets and serials]
  O1 --> RS
  O2 --> RS
  RS --> DB
  U --> RS
  N --> RS
```

## `roads.frost-user-service`

**Functional oracle:** Two operators complete a FROST threshold ceremony for a standard-Ed25519 user leaf without AUTHORITY, and a verified canonical `R9RSVC\0\0` service record preserves its endpoint and required-group set.

This **proposed flow** performs both issuance and service-record verification with threshold operators and checks the resulting user credential, exact service-record layout, and endpoint.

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
  R->>DB: Prepare service record with endpoint and required group set
  Note over R,DB: Proposed stimulus and messages
  U->>RS: Submit user-leaf issuance request
  O1->>RS: Contribute round-one and round-two user ceremony shares
  O2->>RS: Contribute round-one and round-two user ceremony shares
  RS-->>U: Issue canonical R9MC leaf in R9CRED without AUTHORITY
  RS->>RS: Sign R9RSVC\0\0 header and canonical group frame
  RS->>DB: Publish verified service record with original endpoint
  Note over R,DB: Proposed assertions
  R->>R: Verify threshold operators required and standard user lacks AUTHORITY
  R->>R: Verify R9RSVC header group frame signature and preserved endpoint
  Note over R,DB: Proposed teardown
  R->>DB: Preserve ceremonies certificate record length and endpoint evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1496-1657; [roadssrv host gates](../../../../sys/src/libstd_r9/examples/roadssrv/tests/roadssrv_gates.rs); [FROST host gates](../../../../sys/src/libstd_r9/examples/roadssrv/tests/frost.rs).

## `roads.flat-leaf-cheater`

**Functional oracle:** Reject AUTHORITY on a roads leaf with `AuthorityFlagForbiddenOnRoads`, accept a valid NODE leaf, and identify operator 2 when it submits a reused or corrupt share.

The **proposed flow** separates role-validation cases from the threshold-cheater case and requires the attribution to name operator 2, not merely report ceremony failure.

```mermaid
sequenceDiagram
  participant R as Runner
  participant O1 as Honest operator 1
  participant O2 as Cheating operator 2
  participant RS as roadssrv
  participant N as Valid NODE leaf
  Note over R,N: Proposed setup, unexecuted
  R->>RS: Configure canonical flat-leaf role gate and FROST cheater detection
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

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1659-1755; [FROST host gates](../../../../sys/src/libstd_r9/examples/roadssrv/tests/frost.rs).

## `roads.pop-pairwise-lifecycle`

**Functional oracle:** Reject ticket replay, require a valid canonical `R9POP\0\0\0` activation proof for the master before pairwise issuance, expire only squatted pending serials, and revoke master plus both pairwise serials for a UID in canonical `R9CRL\0\0\0`.

This **proposed flow** covers all four lifecycle phases and uses active/non-squatted pending serials as controls during expiry.

```mermaid
sequenceDiagram
  participant R as Runner
  participant N as NODE client
  participant RS as roadssrv
  participant DB as Ticket and serial store
  Note over R,DB: Proposed setup, unexecuted
  R->>DB: Create single-use ticket master UID two pairwise targets and pending serial fixtures
  R->>N: Establish master identity and activation proof keys
  Note over R,DB: Proposed stimulus and messages
  N->>RS: Redeem valid ticket for initial operation
  RS-->>N: Accept first ticket use
  N->>RS: Replay same ticket
  RS-->>N: Reject ticket replay
  N->>RS: Request pairwise certificate before master activation
  RS-->>N: Deny issuance until valid activation proof
  N->>RS: Submit canonical R9POP\0\0\0 activation proof
  N->>RS: Request two pairwise certificates with active master
  RS->>DB: Issue pairwise serials one and two for UID
  R->>RS: Advance expiry for squatted and active pending serials
  RS->>DB: Expire only squatted pending serials
  R->>RS: Revoke master certificate reference and UID
  RS->>DB: Collect and revoke master and both pairwise serials in R9CRL
  N--xRS: Attempt master and both pairwise sessions
  Note over R,DB: Proposed assertions
  R->>R: Verify replay rejection and no pairwise issuance before activation
  R->>R: Verify only squatted pending serials expired
  R->>R: Verify master plus both pairwise serials revoked for UID
  Note over R,DB: Proposed teardown
  R->>DB: Preserve ticket PoP issuance expiry and complete revocation evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#8-roadssrv); [roadssrv design](../../../r9-roadssrv-daemon-design.md), lines 1757-1845; [roadssrv VFS host fixtures](../../../../sys/src/libstd_r9/examples/roadssrv/tests/vfs.rs).

## Benchmarks

This suite defines cryptographic and lifecycle assertions only. Ceremony latency or revocation timing may be measured separately and cannot replace role, attribution, PoP, expiry, or serial-revocation checks.
