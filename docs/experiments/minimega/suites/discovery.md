# `discovery` suite

> **Status:** Planning only; all nine flows are proposed and unexecuted.
> **Verified against:** the planning package dated 2026-12-27.
> **Scope:** Beacon encoding, relay/flooding, authenticated ingress, health/failover, revocation, reaping, and roaming.

The general topology uses a domain authority, a service node, clients, and a controllable relay. `disc.relay-flood` instead requires the explicit linear A–B–C–D subset. Initial discovery and registration are setup assertions in every multi-node experiment, not a tenth experiment ID.

```mermaid
flowchart LR
  DA[da01<br/>domain authority and CRL]
  A[node A<br/>service and beacon origin]
  B[node B<br/>client or relay]
  C[node C<br/>secondary relay]
  D[node D<br/>relay destination]
  N[network fault and capture point]
  DA --- A
  A --- N
  N --- B
  B --- C
  C --- D
  A -. secondary heartbeat path .- C
```

The relay experiment enables only the A–B–C–D path and uses hop limit 3. Other experiments select only their required nodes and explicitly provision or disable routes as stated in their proposed flows.

## `disc.wire`

**Functional oracle:** Exact 208-byte `MeshBeaconV1` encoding, endianness/alignment/padding, 144-byte TBS signature, and malformed-bit rejection.

This **proposed flow** compares a captured beacon with an independent golden vector, verifies the signature over exactly the TBS body, and mutates reserved/malformed bits without re-signing.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A beacon origin
  participant N as Capture point
  participant B as Node B receiver
  Note over R,B: Proposed setup, unexecuted
  R->>A: Register fixed identity and service fixture through native cc
  R->>N: Capture emitted MeshBeaconV1 bytes
  Note over R,B: Proposed stimulus and messages
  A->>N: Emit canonical 208-byte beacon
  N->>R: Return raw frame for byte and field comparison
  A->>B: Send original signed beacon
  B->>B: Verify signature over exact 144-byte TBS body
  N->>B: Inject malformed-bit and bad-padding variants
  B-->>N: Reject malformed beacons
  Note over R,B: Proposed assertions
  R->>R: Verify 208 bytes endianness alignment null padding and golden equality
  R->>R: Verify 144-byte TBS signature and malformed-bit rejection
  Note over R,B: Proposed teardown
  R->>N: Preserve golden comparison captures and receiver verdicts
  R->>R: Remove discovery fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), lines 693-695.

## `disc.relay-flood`

**Functional oracle:** Four-node A–B–C–D relay honors hop limit, suppresses duplicates, and forms no loops.

This **proposed flow** is the G7 vertical slice. It records nonce/hop observations at every relay and returns a duplicate to C to prove suppression rather than mere eventual delivery.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A
  participant B as Node B
  participant C as Node C
  participant D as Node D
  Note over R,D: Proposed setup, unexecuted
  R->>A: Launch only linear A-B-C-D topology
  A->>B: Complete initial discovery and registration
  B->>C: Complete initial discovery and registration
  C->>D: Complete initial discovery and registration
  Note over R,D: Proposed stimulus and messages
  A->>B: Emit beacon with unique nonce and hop_limit 3
  B->>C: Relay decremented-hop beacon
  C->>D: Relay decremented-hop beacon
  D-->>R: Record received nonce and terminal hop count
  D->>C: Return duplicate nonce toward relay
  C->>C: Suppress duplicate without forwarding loop
  B--xA: Assert no repeated beacon returns to origin
  Note over R,D: Proposed assertions
  R->>R: Verify B C D receipt hop-limit compliance duplicate drop and no loops
  Note over R,D: Proposed teardown
  R->>A: Collect per-node nonce hop and forwarding logs
  R->>R: Destroy only four-node run namespace and disks
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 696; [G7 acceptance](../../../minimega-experiments/VERIFICATION.md#2-acceptance-matrix).

## `disc.noise-ingress`

**Functional oracle:** A discovered service completes 1-RTT Noise, validates the certificate, mints a 48-byte grant, and derives matching secrets.

The **proposed flow** begins with discovery, then captures one handshake round trip and compares non-secret key confirmations rather than publishing session secrets.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant B as Node B client
  Note over R,B: Proposed setup, unexecuted
  A->>B: Advertise and register discoverable service with 152-byte MeshCert
  B->>B: Confirm initial discovery and registration
  Note over R,B: Proposed stimulus and messages
  B->>A: Dial discovered service with Noise_IKpsk2 initiation
  A->>A: Validate Ed25519 MeshCert and complete 1-RTT response
  A-->>B: Noise response and 48-byte CapGrant
  B->>A: Confirm grant and derived-session key confirmation
  A-->>B: Matching key confirmation
  Note over R,B: Proposed assertions
  R->>R: Verify one RTT certificate validation and exact 48-byte grant
  R->>R: Verify matching derived secrets through non-secret confirmations
  Note over R,B: Proposed teardown
  R->>A: Preserve transcript grant length and key-confirmation evidence
  R->>R: Zeroize grants and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 697.

## `disc.group-acl`

**Functional oracle:** A caller lacking required group `0x0004` receives `Eperm`.

This **proposed flow** discovers the same service successfully before dialing without the required bit, separating discovery from authorization.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Service requiring 0x0004
  participant C as Node C caller without group
  Note over R,C: Proposed setup, unexecuted
  A->>C: Advertise and register service requiring group 0x0004
  C->>C: Confirm discovery record and caller mask lacks 0x0004
  Note over R,C: Proposed stimulus and messages
  C->>A: Dial discovered service without required group bit
  A->>A: Evaluate caller_mask and required mask
  A-->>C: Reject with Eperm
  C--xA: Attempt service operation after denial
  Note over R,C: Proposed assertions
  R->>R: Verify discovery succeeded and dial failed specifically with Eperm
  R->>R: Verify no service capability or operation was granted
  Note over R,C: Proposed teardown
  R->>A: Preserve discovery ACL transcript and denial
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 698.

## `disc.staged-degrade`

**Functional oracle:** Thirty-second silence marks unhealthy and clears the replica bit while keeping the active channel open.

The **proposed flow** blocks heartbeat/multicast traffic without closing the established service channel, then tests that channel directly.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant N as Heartbeat fault point
  participant B as Node B client
  Note over R,B: Proposed setup, unexecuted
  A->>B: Complete discovery registration and establish active channel
  B->>A: Confirm Healthy status and replica bit set
  Note over R,B: Proposed stimulus and messages
  R->>N: Silence heartbeat interface between A and B for 30 seconds
  A--xN: Suppress heartbeat delivery
  N--xB: Preserve active service channel
  B->>B: Mark service Unhealthy and clear healthy_replicas bit
  B->>A: Read over existing active channel
  A-->>B: Return content without reconnect
  Note over R,B: Proposed assertions
  R->>R: Verify 30-second degradation and replica-bit clear
  R->>R: Verify active channel remains open and usable
  Note over R,B: Proposed teardown
  R->>N: Preserve heartbeat health bit and channel-identity traces
  R->>R: Restore routes and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 699.

## `disc.alt-recovery`

**Functional oracle:** A genuine secondary relay restores healthy state and the replica bit without re-keying; merely unblocking the original port is insufficient.

The **proposed flow** starts from the degraded state, keeps the original path blocked, and sends a real heartbeat through C. It then checks session key/channel continuity.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant B as Unhealthy Node B
  participant C as Genuine secondary relay
  participant N as Original-path fault point
  Note over R,N: Proposed setup, unexecuted
  A->>B: Complete initial registration and establish keyed channel
  R->>N: Block original heartbeat path and observe Unhealthy state
  R->>C: Provision independent secondary relay route
  Note over R,N: Proposed stimulus and messages
  A->>C: Emit heartbeat on secondary route while original remains blocked
  C->>B: Relay genuine heartbeat to B
  B->>B: Promote Healthy and re-assert replica bit without re-key
  B->>A: Use existing keyed active channel
  A-->>B: Confirm same session and mounted service continuity
  R->>N: Verify original port was not simply unblocked
  Note over R,N: Proposed assertions
  R->>R: Verify real secondary heartbeat caused recovery and bit restoration
  R->>R: Verify no re-key and original-path restoration was not the stimulus
  Note over R,N: Proposed teardown
  R->>C: Preserve secondary-route health and key-identity evidence
  R->>R: Restore faults and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 700.

## `disc.roaring-crl`

**Functional oracle:** Mid-session revocation hot-reloads, rejects the active capability in O(1), and prunes discovery records without a crash.

This **proposed flow** revokes B's certificate serial after capability issuance and checks the active channel, `/srv`/discovery visibility, and daemon liveness.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 authority
  participant A as Node A service
  participant B as Node B client
  Note over R,B: Proposed setup, unexecuted
  A->>B: Complete discovery registration and issue active capability
  B->>A: Exercise capability before revocation
  A-->>B: Allow initial operation
  Note over R,B: Proposed stimulus and messages
  DA->>A: Publish revoked.roar containing B cert_serial
  A->>A: Hot-reload Roaring CRL and index serial for O(1) lookup
  B->>A: Use existing EXT_CAP_TOKEN
  A-->>B: Reject active capability and unlink channel
  A->>A: Prune B discovery records without daemon crash
  R->>A: Probe liveness discovery records and revocation lookup path
  Note over R,B: Proposed assertions
  R->>R: Verify hot-reload O(1) active-capability rejection and record pruning
  R->>R: Verify no kernel or service crash and no post-revocation operation
  Note over R,B: Proposed teardown
  R->>DA: Preserve CRL channel discovery and liveness evidence
  R->>R: Zeroize grants and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 701.

## `disc.dead-reap`

**Functional oracle:** Beyond 330 s, `/srv` and `/n/dom` entries are removed and grants zeroized. `meshscale` may accelerate practical execution without weakening the state transition.

The **proposed flow** records the configured scale and maps it to the same beyond-330 s logical deadline; it does not delete entries early merely to make the test faster.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant B as Node B discovery client
  Note over R,B: Proposed setup, unexecuted
  A->>B: Complete discovery registration and mint live grant
  R->>B: Record srv and n/dom entries plus nonzero grant handle
  R->>B: Configure meshscale with explicit logical-time mapping
  Note over R,B: Proposed stimulus and messages
  A--xB: Remain dead beyond logical 330-second deadline
  B->>B: Advance through reap transition without weakening deadline semantics
  B->>B: Remove srv and n/dom entries and zeroize grants
  R->>B: Walk former service paths and inspect grant storage
  B-->>R: Report absent entries and zeroized grant
  Note over R,B: Proposed assertions
  R->>R: Verify beyond-330 logical transition and both namespace removals
  R->>R: Verify grant zeroization and documented meshscale equivalence
  Note over R,B: Proposed teardown
  R->>B: Preserve clock scale namespace and zeroization evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [Phase 6 discovery plan](../../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md), lines 87-100.

## `disc.roaming-rebind`

**Functional oracle:** A valid signed IP/link-generation change re-dials and rebinds the existing mount; forged endpoint updates fail and mounted reads continue.

This **proposed flow** retains mount identity across a genuine endpoint move and injects a forged update before and after the valid rebind attempt.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 signer
  participant A as Node A service
  participant B as Node B mounted client
  participant E as Eve forged updater
  Note over R,E: Proposed setup, unexecuted
  A->>B: Complete discovery registration and mount service
  B->>A: Read baseline content and record mount identity
  Note over R,E: Proposed stimulus and messages
  E->>B: Submit forged endpoint and link-generation update
  B-->>E: Reject invalid signature without changing mount
  DA->>B: Publish valid signed IP and link-generation change
  B->>A: Re-dial new authenticated endpoint
  A-->>B: Rebind existing mount to new channel
  B->>A: Continue reads through original mount
  A-->>B: Return coherent content after roaming
  E->>B: Submit second forged endpoint update
  B-->>E: Reject forgery while preserving rebound mount
  Note over R,E: Proposed assertions
  R->>R: Verify valid signed re-dial and unchanged mount identity
  R->>R: Verify both forged updates fail and mounted reads continue
  Note over R,E: Proposed teardown
  R->>B: Preserve signatures endpoint mount and read-continuity evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [Phase 6 discovery plan](../../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md), lines 92-100.

## Benchmarks

The 30 s, 330 s, and O(1) requirements describe functional health/revocation/reaping semantics. Any wall-clock distributions or route-convergence measurements are separate benchmarks and must include `meshscale` and venue details where applicable.
