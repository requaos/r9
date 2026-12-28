# `discovery` suite

> **Status:** Planning only; all nine flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `MeshBeacon`, `R9CRED\0\0` credentials, `R9CRL\0\0\0`, Noise, and grant source and host fixtures as of 2026-12-28.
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

## Canonical wire and fixture reference

`MeshBeacon` is a bounded variable-length frame with the 8-byte magic `R9BEACON` and no version field. All integers are little-endian.

- Bytes `0..136` are the fixed header: `beacon_epoch` (`u16`), `nonce` (`u64`), `node_id` (`[u8;16]`), `domain` hash (`[u8;16]`), `res_class` (`[u8;16]`), `res_instance` (`[u8;16]`), leaf `issuer_id` (`[u8;16]`), leaf `serial` (`u64`, nonzero), `hop_limit` (`u8`, default 4), `addr_family` (`4`, `6`, or `9`), `port` (`u16`), `net_addr` (`[u8;16]`), `frame_bytes` (`u32`, total frame length), and six reserved zero bytes.
- Bytes `136..frame_bytes-64` are exactly one canonical `R9IDSET\0` `req_groups` frame. The empty 32-byte frame means no group requirement. The maximum set is 984 bytes under the beacon set limits (984 bytes, 52 buckets, 94 containers, 1,048,576 members, 16,384 charge).
- The final 64 bytes are an Ed25519 signature over bytes `0..frame_bytes-64` with domain label `r9 mesh beacon sig\0`. Total frames are `232..=1,184` bytes; TBS bodies are `168..=1,120` bytes. Wrong or trailing lengths, non-zero reserved bytes, bad magic/family/text/zero fields, a noncanonical set, a header/set length mismatch, or any one-bit flip fails closed.
- The signing key is the issuer-signed Ed25519 beacon key in leaf certificate bytes `144..176` (`NODE` or `NODE|USER`). The frame carries only the complete leaf certificate reference `(domain, issuer_id, serial)` and node ID; it never carries or substitutes an unsigned key.
- Verification requires an independently configured domain hash, trusted root pin/publication pin state, the exact stored canonical `R9CRED\0\0` credential for the leaf reference and node ID, and a fresh complete canonical `R9CRL\0\0\0` that does not revoke either the leaf or authority parent reference (or named UID for `NODE|USER`). Factotum replies `ok`, `revoked`, or `bad`; missing trust, credential, or CRL data is `bad`.
- Authentication and admission are separate: `req_groups` is signed service metadata and the discovery pre-filter passes only when `req_groups` is empty or is a subset of the caller's full-width granted/effective group set (`IdSet64`). Passing that pre-filter never authorizes service access; the service decision is made after canonical Noise authentication and live RBAC/grant evaluation.
- UDP receive buffering is `52 + 1,184 + 1 = 1,237` bytes; overlay receive buffering is `40 + 1,184 = 1,224` bytes. The 40-byte overlay shim keeps maximum datagrams within the IPv6 minimum-MTU UDP payload. Relays re-emit the exact signed frame bytes without editing or re-signing, decrement only the outer overlay shim hop limit, suppress duplicates by `(domain, node_id, nonce)` for the 60 s/meshscale TTL with at most 16,384 cache entries, and never alter the signed `hop_limit`.
- Health timing remains 30 s unhealthy, 330 s dead, 60 s nonce/relay TTL, and 5 s periodic emission, scaled by `meshscale`.

Current guest command and fixture surfaces used by the separate QEMU discovery gate are:

- `beacon -r gpu:compute -p 564 -g 4 -d mesh &` uses repeatable decimal GIDs for the full-width required-group set; `--req-groups` accepts exact canonical set hex, and explicit `--node`, `--issuer`, `--serial` must match the certified Factotum credential. There is no serial or group mask flag.
- `discover -d mesh -m 1 -P discover &` derives node ID, domain, and granted groups from the verified local credential; there is no `-g` mask flag. `--profile` selects the canonical protected profile and `--unhealthy-after`/`--dead-after` override test timings.
- `migctl ls-targets` renders canonical full-width descriptors carrying `node=`, `domain=`, `issuer=`, decimal `serial=`, optional `parent_issuer=`/`parent_serial=`, and `req_groups=` as lowercase hex of the exact canonical `R9IDSET\0` frame. Mask/narrow fields are rejected; target eligibility uses the same subset predicate and full-reference canonical CRL check.
- `gates/mesh/discovery-fixtures.sh <r9-root> <out-dir> [domain] [gids]` invokes `migctl --example mesh_fixture -- init <out-dir> <domain> <gids>` to generate canonical authority pins, PSKs, `R9CRED\0\0` credentials, `R9CRL\0\0\0` lists, descriptors, status files, and sample `golden-beacon.hex`, `golden-tbs.hex`, `golden-req-groups.hex`, and `golden-signer.hex` files. With the default domain `mesh` and one GID `4`, the generated set frame is 50 bytes, the TBS is 186 bytes, the beacon is 250 bytes, and the signer key is 32 bytes. Deterministic minimum (232-byte), seven-GID ordinary, and maximum (1,184-byte) vectors are pinned in the beacon integration tests.

These commands, fixtures, and host golden vectors are host/QEMU evidence only; they do not satisfy a minimega row.

## `disc.wire`

**Functional oracle:** Exact canonical `R9BEACON` bounded-variable encoding, endianness/alignment/padding, signed TBS boundary at `frame_bytes - 64`, `req_groups` canonical set encoding, and malformed-bit rejection.

This **proposed flow** compares a captured beacon with a deterministic canonical golden vector, verifies the signature over exactly the TBS body, and mutates reserved, length, set, and signature bits without re-signing.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A beacon origin
  participant N as Capture point
  participant B as Node B receiver
  Note over R,B: Proposed setup, unexecuted
  R->>A: Register certified canonical credential and service fixture through native cc
  R->>N: Capture emitted R9BEACON bytes
  Note over R,B: Proposed stimulus and messages
  A->>N: Emit canonical R9BEACON frame with req_groups
  N->>R: Return raw frame for byte and field comparison
  A->>B: Send original signed beacon
  B->>B: Verify signature over TBS bytes 0..frame_bytes-64
  N->>B: Inject malformed length reserved set and signature variants
  B-->>N: Reject malformed beacons
  Note over R,B: Proposed assertions
  R->>R: Verify R9BEACON header fields endianness padding req_groups bounds and golden equality
  R->>R: Verify Ed25519 TBS signature full leaf reference and malformed-bit rejection
  Note over R,B: Proposed teardown
  R->>N: Preserve golden comparison captures and receiver verdicts
  R->>R: Remove discovery fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), lines 693-695; [canonical beacon vectors](../../../../sys/src/libstd_r9/examples/beacon/tests/canonical.rs).

## `disc.relay-flood`

**Functional oracle:** Four-node A–B–C–D relay re-emits the exact signed frame, honors duplicate suppression and the signed hop limit, decrements only the outer overlay shim hop limit, and forms no loops.

This **proposed flow** is the discovery vertical slice. It records nonce, signed hop limit, and outer shim hop observations at every relay and returns a duplicate to C to prove suppression rather than mere eventual delivery.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A
  participant B as Node B
  participant C as Node C
  participant D as Node D
  Note over R,D: Proposed setup, unexecuted
  R->>A: Launch only linear A-B-C-D topology
  A->>B: Complete initial discovery and canonical Noise registration
  B->>C: Complete initial discovery and canonical Noise registration
  C->>D: Complete initial discovery and canonical Noise registration
  Note over R,D: Proposed stimulus and messages
  A->>B: Emit beacon with unique nonce and signed hop_limit 3
  B->>C: Re-emit exact signed frame with outer shim hop decremented
  C->>D: Re-emit exact signed frame with outer shim hop decremented
  D-->>R: Record received nonce signed hop and terminal shim hop
  D->>C: Return duplicate nonce toward relay
  C->>C: Suppress duplicate by domain node and nonce cache key
  B--xA: Assert no repeated beacon returns to origin
  Note over R,D: Proposed assertions
  R->>R: Verify exact frame bytes unchanged signed hop unchanged cache bounds and no loops
  Note over R,D: Proposed teardown
  R->>A: Collect per-node nonce hop and forwarding logs
  R->>R: Destroy only four-node run namespace and disks
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 696; [discovery vertical-slice acceptance](../../../minimega-experiments/VERIFICATION.md#2-acceptance-matrix).

## `disc.noise-ingress`

**Functional oracle:** A discovered service completes a canonical Noise exchange, validates the full chain against canonical credentials and fresh CRL state, returns a variable `R9GRANT\0` grant carrying the exact effective group set, and derives matching secrets.

The **proposed flow** begins with discovery, then captures the canonical Noise exchange and compares non-secret key confirmations rather than publishing session secrets. Current wire bounds are `Msg1` 448..=131,744 bytes, `Msg2` 240..=65,744 bytes, `ClientDone` 80 bytes, and `ServerDone` 560..=197,360 bytes; `R9GRANT\0` is a 144-byte prefix plus one canonical `R9IDSET\0` set frame, 176..=65,680 bytes.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant B as Node B client
  Note over R,B: Proposed setup, unexecuted
  A->>B: Advertise and register discoverable service with canonical R9CRED credential
  B->>B: Confirm initial discovery and registration
  Note over R,B: Proposed stimulus and messages
  B->>A: Dial discovered service with canonical Noise initiation
  A->>A: Validate chain parent references fresh R9CRL and group ceiling
  A-->>B: Noise response and R9GRANT with exact effective set
  B->>A: Confirm grant ClientDone and derived-session key confirmation
  A-->>B: Matching ServerDone key confirmation
  Note over R,B: Proposed assertions
  R->>R: Verify canonical handshake certificate validation and variable grant bounds
  R->>R: Verify exact effective group set and matching derived secrets
  Note over R,B: Proposed teardown
  R->>A: Preserve transcript grant length and key-confirmation evidence
  R->>R: Zeroize grants and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 697.

## `disc.group-acl`

**Functional oracle:** A caller whose full-width granted group set lacks required GID `4` is rejected by the discovery `req_groups` pre-filter without projection or dial; a direct service attempt is also denied `Eperm` by canonical RBAC after authentication. Passing the pre-filter never grants service access.

This **proposed flow** separates discovery admission from service authorization and checks both the pre-filter and the post-authentication denial.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Service requiring GID 4
  participant C as Node C caller without GID 4
  Note over R,C: Proposed setup, unexecuted
  A->>C: Advertise and register service with req_groups containing GID 4
  C->>C: Derive granted set from verified credential and confirm GID 4 is absent
  Note over R,C: Proposed stimulus and messages
  C->>C: Evaluate req_groups subset of granted set and reject discovery admission
  C->>A: Separately dial service directly and complete canonical Noise
  A->>A: Evaluate effective RBAC service permission and groups
  A-->>C: Reject service access with Eperm
  C--xA: Attempt service operation after denial
  Note over R,C: Proposed assertions
  R->>R: Verify discovery admission rejected and direct service dial failed with Eperm
  R->>R: Verify no service capability or operation was granted
  Note over R,C: Proposed teardown
  R->>A: Preserve discovery admission ACL transcript and denial
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 698.

## `disc.staged-degrade`

**Functional oracle:** Thirty-second silence marks the service unhealthy and clears its health replica bit while keeping the active channel open.

The **proposed flow** blocks heartbeat/multicast traffic without closing the established service channel, then tests that channel directly. Meshscale may shorten the logical interval without changing the transition.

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
  R->>N: Silence heartbeat interface between A and B for 30 logical seconds
  A--xN: Suppress heartbeat delivery
  N--xB: Preserve active service channel
  B->>B: Mark service Unhealthy and set health replica bit down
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

The **proposed flow** starts from the degraded state, keeps the original path blocked, and sends a real periodic beacon through C. It then checks session key/channel continuity.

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
  A->>C: Emit periodic signed beacon on secondary route while original remains blocked
  C->>B: Relay genuine signed beacon to B
  B->>B: Promote Healthy and re-assert replica bit without re-key
  B->>A: Use existing keyed active channel
  A-->>B: Confirm same session and mounted service continuity
  R->>N: Verify original port was not simply unblocked
  Note over R,N: Proposed assertions
  R->>R: Verify real secondary beacon caused recovery and bit restoration
  R->>R: Verify no re-key and original-path restoration was not the stimulus
  Note over R,N: Proposed teardown
  R->>C: Preserve secondary-route health and key-identity evidence
  R->>R: Restore faults and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 700.

## `disc.roaring-crl`

**Functional oracle:** Mid-session revocation hot-reloads a fresh canonical `R9CRL\0\0\0`, rejects the active capability through indexed full-reference lookup, and prunes discovery records and grants without a crash. Equal serials under different issuers are independent.

This **proposed flow** revokes B's complete leaf certificate reference after capability issuance and checks the active channel, `/srv`/discovery visibility, and daemon liveness. Leaf, authority-parent, and named-UID references are all rechecked.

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
  DA->>A: Publish signed R9CRL containing B full certificate reference
  A->>A: Verify fresh CRL under pinned root and index full reference
  B->>A: Use existing capability token
  A-->>B: Reject active capability close channel and zeroize grant
  A->>A: Prune B discovery records without daemon crash
  R->>A: Probe liveness discovery records and revocation lookup path
  Note over R,B: Proposed assertions
  R->>R: Verify fresh-CRL indexed rejection complete-reference pruning and liveness
  R->>R: Verify no kernel or service crash and no post-revocation operation
  Note over R,B: Proposed teardown
  R->>DA: Preserve CRL channel discovery and liveness evidence
  R->>R: Zeroize grants and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [discovery verification matrix](../../../r9-mesh-service-discovery.md), line 701.

## `disc.dead-reap`

**Functional oracle:** Beyond 330 s, `/srv` and `/n/dom` entries are removed, channels close, and grants are zeroized. `meshscale` may accelerate practical execution without weakening the state transition.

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
  B->>B: Remove srv and n/dom entries close channel and zeroize grants
  R->>B: Walk former service paths and inspect grant storage
  B-->>R: Report absent entries and zeroized grant
  Note over R,B: Proposed assertions
  R->>R: Verify beyond-330 logical transition and both namespace removals
  R->>R: Verify channel closure grant zeroization and documented meshscale equivalence
  Note over R,B: Proposed teardown
  R->>B: Preserve clock scale namespace and zeroization evidence
  R->>R: Remove fixtures and isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [historical discovery gate design](../../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md), lines 87-100.

## `disc.roaming-rebind`

**Functional oracle:** A valid signed IP/link-generation change from the same node credential re-dials and rebinds the existing mount; forged endpoint updates fail and mounted reads continue. A credential or reference change is not roaming and requires a fresh canonical Noise authentication.

This **proposed flow** retains mount identity across a genuine endpoint move and injects a forged update before and after the valid rebind attempt. It separately checks that a new leaf reference is recorded as pending authentication rather than copied onto the open channel.

```mermaid
sequenceDiagram
  participant R as Runner
  participant A as Node A service
  participant B as Node B mounted client
  participant E as Eve forged updater
  Note over R,E: Proposed setup, unexecuted
  A->>B: Complete discovery registration and mount service
  B->>A: Read baseline content and record mount identity
  Note over R,E: Proposed stimulus and messages
  E->>B: Submit forged endpoint beacon signed by wrong key
  B-->>E: Reject invalid signature without changing mount
  A->>B: Emit valid signed beacon with new endpoint and link generation
  B->>A: Re-dial new authenticated endpoint with same credential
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

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#4-discovery); [historical discovery gate design](../../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md), lines 92-100.

## Benchmarks

The 30 s, 330 s, and indexed-lookup requirements describe functional health/revocation/reaping semantics. Any wall-clock distributions or route-convergence measurements are separate benchmarks and must include `meshscale` and venue details where applicable.
