# `permissions.messaging` suite

> **Status:** Planning only; all seven flows are proposed and unexecuted.
> **Reference baseline:** canonical `R9RBAC\0\0` policy, `R9US` directory, full-width principal identities, and host messaging fixtures as of 2026-12-28.
> **Scope:** Fossil/upas mail, private/public/direct/dual-view chat, and live signed-policy ACL changes.

The proposed subset separates Larry, Curly, Moe, Bob, Eve, and anonymous identities. Fossil and the upas/chat services hold distinct fixtures; Eve's capture point observes network bytes without receiving plaintext authorization. Current host fixtures compile canonical `R9RBAC\0\0` images over a verified `R9US` directory using full-width UIDs/GIDs and canonical `R9MC`/`R9CRED\0\0` identities; the host suite covers mailbox ACLs, native upas reload on an open fid, and private/public chat-room visibility. The explicit dual-view fixture remains proposed.

```mermaid
flowchart LR
  DA[da01<br/>identities and messaging policy]
  FS[fossil01<br/>Fossil mailbox]
  U[cpu01<br/>upas and chat services]
  L[term01<br/>Larry]
  C[term02<br/>Curly]
  M[cpu02<br/>Moe]
  B[cpu03<br/>Bob]
  E[cpu04<br/>Eve and anonymous capture]
  DA --> FS
  DA --> U
  L --> U
  C --> U
  M --> U
  B --> U
  E --> U
  L --> FS
  C --> FS
  M --> FS
  E --> FS
```

## `perm.mail-fossil-acl`

**Functional oracle:** Curly reads her Fossil mailbox; Moe and anonymous are denied.

This **proposed flow** uses the same mailbox fixture for all three principals and checks denied walk/read paths, not merely absent directory listings.

```mermaid
sequenceDiagram
  participant R as Runner
  participant FS as fossil01
  participant C as Curly
  participant M as Moe
  participant A as Anonymous
  Note over R,A: Proposed setup, unexecuted
  R->>FS: Create Curly mailbox and seed known message through native cc
  Note over R,A: Proposed stimulus and messages
  C->>FS: Walk mailbox and read seeded body
  FS-->>C: Return Curly message content
  M->>FS: Attempt mailbox walk and body read
  FS-->>M: Deny mailbox access
  A->>FS: Attempt anonymous walk and body read
  FS-->>A: Deny anonymous mailbox access
  Note over R,A: Proposed assertions
  R->>R: Verify Curly content match and both unauthorized identities denied
  Note over R,A: Proposed teardown
  R->>FS: Preserve ACL responses and remove mail fixture
  R->>R: Clean isolated namespace and disks
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [host messaging suite](../../../../tools/perm-suites/tests/suite5_mail_chat.rs).

## `perm.mail-upas-acl`

**Functional oracle:** Curly reads native upas content; Moe, Eve, and anonymous mailbox walks fail closed.

The **proposed flow** exercises native upas rather than substituting the Fossil mailbox path and tests all three unauthorized walkers.

```mermaid
sequenceDiagram
  participant R as Runner
  participant U as upas service
  participant C as Curly
  participant M as Moe
  participant E as Eve
  participant A as Anonymous
  Note over R,A: Proposed setup, unexecuted
  R->>U: Seed native upas mailbox with known Curly content
  Note over R,A: Proposed stimulus and messages
  C->>U: Walk native mailbox and read message
  U-->>C: Return expected upas content
  M->>U: Walk Curly mailbox as Moe
  U-->>M: Fail closed
  E->>U: Walk Curly mailbox as Eve
  U-->>E: Fail closed
  A->>U: Walk Curly mailbox anonymously
  U-->>A: Fail closed
  Note over R,A: Proposed assertions
  R->>R: Verify Curly native read and Moe Eve anonymous walk denials
  Note over R,A: Proposed teardown
  R->>U: Preserve native upas responses and delete fixture
  R->>R: Clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [host messaging suite](../../../../tools/perm-suites/tests/suite5_mail_chat.rs).

## `perm.mail-live-reload`

**Functional oracle:** An open upas body fid is denied after demotion and readable after promotion without reconnect.

This **proposed flow** keeps the body fid and transport unchanged across two live signed-policy updates, each carrying an incremented full-`u64` policy sequence and verified `R9US` directory.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 policy
  participant U as upas service
  participant C as Curly
  Note over R,C: Proposed setup, unexecuted
  R->>DA: Grant Curly mail read at initial signed policy generation
  C->>U: Connect and open message body fid
  U-->>C: Return readable body fid
  Note over R,C: Proposed stimulus and messages
  R->>DA: Demote Curly and publish next signed policy generation
  DA->>U: Hot-reload demotion into open state
  C->>U: Read existing body fid
  U-->>C: Deny read after demotion
  R->>DA: Promote Curly and publish next signed policy generation
  DA->>U: Hot-reload promotion into same open state
  C->>U: Read same body fid without reconnect
  U-->>C: Return expected body
  Note over R,C: Proposed assertions
  R->>R: Verify deny then allow on unchanged fid and transport
  Note over R,C: Proposed teardown
  R->>U: Preserve policy generations fid identity and responses
  R->>R: Remove fixture and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [host messaging suite](../../../../tools/perm-suites/tests/suite5_mail_chat.rs).

## `perm.chat-private-room`

**Functional oracle:** Larry posts and Curly reads private `pair_ab`; Eve and anonymous cannot traverse it.

The **proposed flow** checks room traversal explicitly before attempting message reads, preventing a hidden-but-listable room from passing.

```mermaid
sequenceDiagram
  participant R as Runner
  participant U as chat service
  participant L as Larry
  participant C as Curly
  participant E as Eve
  participant A as Anonymous
  Note over R,A: Proposed setup, unexecuted
  R->>U: Create private pair_ab room for Larry and Curly
  Note over R,A: Proposed stimulus and messages
  L->>U: Post known private message to pair_ab
  U-->>L: Confirm private post
  C->>U: Traverse pair_ab and read message
  U-->>C: Return Larry message
  E->>U: Attempt pair_ab traversal and read
  U-->>E: Deny traversal and read
  A->>U: Attempt anonymous pair_ab traversal and read
  U-->>A: Deny traversal and read
  Note over R,A: Proposed assertions
  R->>R: Verify Larry post Curly read and Eve anonymous traversal denial
  Note over R,A: Proposed teardown
  R->>U: Preserve room ACL and message responses
  R->>R: Remove room and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [host messaging suite](../../../../tools/perm-suites/tests/suite5_mail_chat.rs).

## `perm.chat-public-live-demotion`

**Functional oracle:** Eve can use the public lobby; removing Curly immediately denies his open post fid and re-adding restores it.

This **proposed flow** proves that public access coexists with principal-specific live revocation and that the open post fid is reused.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 policy
  participant U as chat service
  participant E as Eve
  participant C as Curly
  Note over R,C: Proposed setup, unexecuted
  R->>U: Create public lobby and admit Curly as poster
  C->>U: Open lobby post fid
  Note over R,C: Proposed stimulus and messages
  E->>U: Read and post permitted public-lobby content
  U-->>E: Allow public lobby use
  R->>DA: Remove Curly and publish next signed membership policy
  DA->>U: Hot-reload removal into open post state
  C->>U: Post through already-open fid
  U-->>C: Deny immediately after removal
  R->>DA: Re-add Curly and publish next signed membership policy
  DA->>U: Hot-reload restored posting rights
  C->>U: Post through the same open fid
  U-->>C: Accept restored post
  Note over R,C: Proposed assertions
  R->>R: Verify Eve public use and Curly deny then restore without reconnect
  Note over R,C: Proposed teardown
  R->>U: Preserve membership updates fid identity and post results
  R->>R: Remove lobby and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [host messaging suite](../../../../tools/perm-suites/tests/suite5_mail_chat.rs).

## `perm.chat-direct-privacy`

**Functional oracle:** Larry→Curly direct mail/chat is hidden from Moe; Eve captures only authenticated ciphertext and tampering fails.

The **proposed flow** checks service-level visibility and wire-level confidentiality independently. Eve must possess captured bytes for the ciphertext assertion to be meaningful.

```mermaid
sequenceDiagram
  participant R as Runner
  participant L as Larry
  participant U as mail and chat service
  participant C as Curly
  participant M as Moe
  participant E as Eve capture point
  Note over R,E: Proposed setup, unexecuted
  R->>U: Provision Larry to Curly direct mail and chat channel
  R->>E: Start authenticated-wire capture without channel keys
  Note over R,E: Proposed stimulus and messages
  L->>U: Send direct mail and chat plaintext to Curly
  U->>C: Deliver direct mail and chat
  C-->>R: Confirm exact plaintext receipt
  M->>U: Enumerate and read Larry to Curly direct content
  U-->>M: Deny and hide direct content
  L->>E: Direct traffic crosses capture point as authenticated ciphertext
  E->>E: Modify captured ciphertext and inject tampered frame
  E->>U: Deliver tampered frame
  U-->>E: Reject authentication failure without plaintext delivery
  Note over R,E: Proposed assertions
  R->>R: Verify Curly receipt Moe hidden and Eve capture lacks plaintext
  R->>R: Verify tampering fails and no modified message is accepted
  Note over R,E: Proposed teardown
  R->>E: Preserve ciphertext capture tamper result and service audit
  R->>R: Remove channel fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [permission test plan](../../../r9-mesh-permissions-and-test-plan.md), lines 397-408.

## `perm.chat-dual-visibility`

**Functional oracle:** Moe→Larry CC `stooges` appears in Larry's user/group views and Curly's group view, but neither Bob nor Eve sees it. An explicit dual-view fixture/API is required; an inferred substitute is invalid.

This **proposed flow** queries each named view separately and records the fixture/API identity so visibility cannot be inferred from a single aggregated listing.

```mermaid
sequenceDiagram
  participant R as Runner
  participant U as chat dual-view API
  participant M as Moe
  participant L as Larry
  participant C as Curly
  participant B as Bob
  participant E as Eve
  Note over R,E: Proposed setup, unexecuted
  R->>U: Create explicit user and group dual-view fixture with stooges
  Note over R,E: Proposed stimulus and messages
  M->>U: Send direct message to Larry with CC stooges
  U-->>M: Confirm addressed message
  L->>U: Query Larry user view and Larry group view
  U-->>L: Return message in both views
  C->>U: Query Curly group view
  U-->>C: Return message through stooges membership
  B->>U: Query Bob user and group views
  U-->>B: Hide message from both views
  E->>U: Query Eve user and group views
  U-->>E: Hide message from both views
  Note over R,E: Proposed assertions
  R->>R: Verify explicit dual-view fixture and all seven visibility outcomes
  R->>R: Verify no inferred substitute or aggregate-only assertion was used
  Note over R,E: Proposed teardown
  R->>U: Preserve per-view results fixture identity and message audit
  R->>R: Remove fixture and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#35-permissionsmessaging); [permission test plan](../../../../.planning/r9-permissions-and-test-plan.md), lines 367-372.

## Benchmarks

Messaging delivery latency may be measured separately, but this suite's acceptance criteria are functional visibility, privacy, authentication, and live-policy assertions only.
