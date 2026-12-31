# r9 mesh service discovery specification

> **Status:** Current implementation specification for the canonical `MeshBeacon` and discovery stack, plus the frozen 06-16 `domstate` discovery contract (contract only; no `domstate` implementation or test evidence exists yet). Host suites and fixture generation are implemented; live multi-node gates remain pending as described under [Verification and venue boundaries](#verification-and-venue-boundaries).
> **Verified against:** 2026-12-28 canonical mesh/RBAC cutover source for the current discovery implementation; `domstate` resource/instance and endpoint-only boundaries frozen by the 06-16 contract freeze.
> **Scope:** Canonical signed discovery beacons, verifier trust, admission pre-filtering, relay and health behavior, `/srv` and `/n/dom` projection, the descriptor consumed by `migctl`, and the frozen discovery contract for the replicated `domstate` service (resource class/instance, RBAC scope, and endpoint-only relation to membership and quorum). Identity envelopes are in [Identity and credential formats](mesh/identity-and-credential-formats.md); operator workflows are in [Discovery and enrollment](mesh/discovery-and-enrollment.md); the service contract is in [`domstate`](mesh/domstate.md).

## 1. Purpose and boundaries

r9 nodes announce services without a central directory. A node signs a compact resource record and sends it to local multicast groups and mesh overlay links. Receivers authenticate the record against independently pinned domain trust, track liveness, and project dialable services into the filesystem namespace. All communication uses the `/net` synthetic file tree and `#s` service posting; there are no Berkeley sockets or global registries.

The discovery stack has four layers:

1. **Identity:** a 16-byte `NodeId` derived from the node's static X25519 key and a 16-byte domain hash derived from the domain name, bound together by a canonical `R9MC` certificate and `R9CRED\0\0` credential.
2. **Signed announcements:** a bounded variable-length `MeshBeacon` frame (`R9BEACON`) carrying the full leaf certificate reference and a canonical `R9IDSET\0` required-group set, signed by the Ed25519 key bound in the leaf certificate.
3. **Authenticated service dial:** after discovery, canonical Noise (`Noise_IKpsk2` pattern notation) and a canonical `R9GRANT\0` capability exchange authenticate the service channel and carry the full verified identity; discovery admission is never service authorization.
4. **Health and namespace projection:** a staged 30-second/330-second health machine controls `/srv` descriptors, `/n/dom` metadata, replica health, roaming rebind, and revocation pruning.

The discovery contract for the replicated domain-state service (`domstate`) is frozen by the 06-16 contract only: the service is advertised as `res_class="domstate"` with `res_instance` equal to the first 16 lowercase hex characters of `cluster_id`, and its commands authenticate under RBAC scope `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>`. Discovery supplies endpoints only; it does not establish membership or quorum. Membership comes solely from the authority-signed static `R9DSMBR\0` record, and Raft health is independent of the 30-second/330-second beacon lifecycle. Replicas and serving nodes keep membership and persisted endpoints (last-known endpoints) so a discovery outage cannot prevent quorum formation. No `domstate` implementation or host/live evidence exists yet; see [§2.4](#24-domstate-service-specifier) and [`domstate`](mesh/domstate.md).

Discovery beacon, identity certificate/credential/CRL, authorization policy, membership/effective-group views, the `domstate` static membership record and Raft service state, CPU clone reply (`R9CPU1`), Roads activation notification (`R9-ROADS-01`), migration identity restoration, and telemetry are independent protocol namespaces. They are not versions of one general mesh protocol. Older fixed-size beacons, masks, narrow serials, and handshake records are rejected; there is no dual decoder or fallback path.

Implementation owners:

- [`crypto/src/beacon.rs`](../crypto/src/beacon.rs): `MeshBeacon`, magic/offsets/limits/labels, signing and verification helpers, `BeaconKeyPop`, and `groups_admit`.
- [`crypto/src/identity/`](../crypto/src/identity/): certificates, credentials, directories, CRLs, revocation state, and references.
- [`sys/src/libstd_r9/examples/beacon/`](../sys/src/libstd_r9/examples/beacon/): broadcaster core, CLI, endpoint clock, and Factotum signing RPC client.
- [`sys/src/libstd_r9/examples/discover/`](../sys/src/libstd_r9/examples/discover/): validator, health state machine, relay cache, projection, CRL watch, and CLI.
- [`sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs`](../sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs): `proto=mesh_beacon_sign` and `proto=mesh_beacon_verify` RPCs.
- [`sys/src/libstd_r9/examples/migctl/src/discovery.rs`](../sys/src/libstd_r9/examples/migctl/src/discovery.rs): full-width migration descriptors and selector.

## 2. Identity and resource specifiers

### 2.1 Domain and node identifiers

A domain name is hashed with a domain separator:

```text
domain_hash = BLAKE3-128("r9 mesh authdom" || exact_domain_name_bytes)
NodeId      = BLAKE3-128("r9 mesh node id" || static_x25519_public_key)
```

A `NodeId` identifies a static transport key, not an IP address, login UID, certificate serial, or beacon signing key. An `AUTHORITY` certificate uses a dual-key binding:

```text
authority_binding_id = BLAKE3-128("r9 mesh auth key" || x25519_public || ed25519_signing_public)
```

A leaf certificate's canonical 256-byte `R9MC` object binds its domain, issuer ID, issuer-local full-width serial (`u64`), role (`NODE=1`, `NODE|USER=3`, `AUTHORITY=4`), validity epochs, subject UID for users, node ID, static X25519 key, group commitment, and — for `NODE` and `NODE|USER` — the Ed25519 beacon signing key at bytes `144..176`. Authority certificates keep the authority layout and are parent certificates, never beacon leaves.

### 2.2 Exported resource specifiers

A service's resource specifier is carried in the beacon as two 16-byte NUL-padded printable-ASCII fields:

- **Class (`res_class`):** resource family, for example `gpu`, `fossil`, `venti`, `cpu`, `terminal`, `audio`, or `domstate`.
- **Instance (`res_instance`):** unit or operational role, for example `0`, `1`, `compute`, `main`, `display`, or `desk`.

Each field is 1..16 bytes of printable ASCII, NUL-padded, with no trailing data after the NUL padding, and rejects empty, `.`, `..`, `/`, control characters, and whitespace. The service port is separate; there is no attributes field and no group bitmask in the beacon. The only group metadata is the canonical `req_groups` set.

### 2.3 Namespace conventions

When discovery authenticates a peer, it publishes two distinct views:

```text
/srv/<node_hex>_<res_class>_<res_instance>
/n/dom/<dom>/services/<res_class>/<res_instance>/<node_hex>
/n/dom/<dom>/services/<res_class>/<res_instance>/<node_hex>.status
```

`/srv/<name>` is an authenticated file descriptor posted to `#s`; it is not a text metadata file. `/n/dom` is filesystem metadata containing the canonical projection fields:

```text
node=<32 lowercase hex>
domain=<32 lowercase hex>
issuer=<32 lowercase hex>
serial=<decimal u64>
parent_issuer=<32 lowercase hex>       # present when the credential has an authority parent
parent_serial=<decimal u64>            # present with parent_issuer
cred=<64 lowercase hex BLAKE3 digest>  # digest of exact stored credential bytes
req_groups=<lowercase hex>             # exact canonical R9IDSET\0 frame
endpoint=<ipv4!port or [ipv6]!port>
status=<healthy|unhealthy|dead>
```

The sibling `.status` file contains `healthy route=direct\n` or `unhealthy silence=<n>s\n`. Health changes also send `health <replica> up|down` to `/dev/mnt/ctl` or `#m/ctl`. `devsrv` accepts only file descriptors, so status text cannot live under `/srv`.

### 2.4 `domstate` service specifier

The frozen 06-16 contract defines discovery for the replicated domain-state service; no `domstate` implementation, replica deployment, or host/live test evidence exists yet. The service specification is in [`domstate`](mesh/domstate.md).

- **Resource specifier:** `res_class="domstate"`; `res_instance` is exactly the first 16 lowercase hex characters of the 16-byte `cluster_id` (the lowercase hex of `cluster_id[0..8]`). Both fields obey the §2.2 beacon text limits.
- **RBAC scope:** service commands authenticate under `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>`, with full-width lowercase hex domain and cluster IDs. `READ` covers status and leader lookup; `WRITE` covers allowance, meter, detached-session, journal-backup, and migration commands; `DELEGATE` is reserved for offline administrative provisioning or replacement and never grants runtime membership mutation.
- **Endpoint-only boundary:** discovery supplies endpoints only; it does not establish membership or quorum. Membership comes solely from the authority-signed static three-voter `R9DSMBR\0` record (signer KID, nonzero membership sequence, domain, cluster ID, issuer ID, sorted unique voter `NodeId`s, and one canonical initial endpoint per voter). Raft health is independent of the 30-second/330-second beacon lifecycle. Replicas keep membership and **persisted endpoints** (last-known endpoints) so a discovery outage cannot prevent quorum formation. No signing secret enters discovery, Nix, or argv.
- **Replacement and unchanged discovery rules:** offline replica replacement uses the signed higher-sequence membership record plus an authenticated snapshot/log copy, not discovery; a wiped replica never rejoins as an empty voter. All other discovery beacon, dial, and admission rules in this document remain unchanged.

## 3. `MeshBeacon` wire protocol

### 3.1 Multicast and overlay endpoints

`beacon` emits to the IPv6 link-local and site-local and IPv4 scoped multicast groups and to writable mesh overlay endpoints:

- `[ff02::9:9]!9999` (IPv6 link-local; TTL 4 in the current broadcaster).
- `239.9.9.9!9999` (IPv4 administratively scoped; TTL 2 in the current broadcaster).
- `[ff05::9:9]!9999` (IPv6 site-local; TTL 4 in the current broadcaster).
- `/net/mesh/<peer>/data` as raw datagram frames when present.

`discover` listens on discovery port `9999` by default, joins `239.9.9.9` and `ff02::9:9` per local address, and re-announces listeners when `linkgen` changes. `beacon` detects IP or `linkgen` changes from `/net/ipselftab` and `#l0/ifstats`/`/net/ether0/ifstats` and forces an immediate beacon at the new endpoint.

### 3.2 Frame layout

All integers are unsigned little-endian. The frame is variable-length and consists of a 136-byte fixed header, exactly one canonical `R9IDSET\0` frame, and a 64-byte Ed25519 signature. The signed To-Be-Signed (TBS) body is bytes `0..frame_bytes-64`; the signature is `Ed25519(BEACON_SIGN_LABEL || TBS)` where `BEACON_SIGN_LABEL = b"r9 mesh beacon sig\0"`.

| Offset | Size | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9BEACON`; no version field. |
| `8..10` | 2 | `beacon_epoch` | `u16`; endpoint-change generation, wraps and is at least 1 on change. |
| `10..18` | 8 | `nonce` | `u64`; strictly increasing per `(domain,node_id)` anti-replay. |
| `18..34` | 16 | `node_id` | Leaf certificate node ID; must equal the derived node ID. |
| `34..50` | 16 | `domain` | 16-byte domain hash; leaf reference domain part. |
| `50..66` | 16 | `res_class` | NUL-padded printable text, 1..16 bytes. |
| `66..82` | 16 | `res_instance` | Same text rules. |
| `82..98` | 16 | `issuer_id` | Nonzero leaf issuing issuer ID; leaf reference part. |
| `98..106` | 8 | `serial` | `u64`, nonzero; full-width leaf serial. |
| `106` | 1 | `hop_limit` | `u8`; default 4; signed and never decremented by relays. |
| `107` | 1 | `addr_family` | Codec accepts `4`, `6`, or `9`; discovery dials only `4` or `6` with nonzero port. |
| `108..110` | 2 | `port` | `u16`. |
| `110..126` | 16 | `net_addr` | Native IPv6 bytes or IPv4-mapped IPv6 bytes. |
| `126..130` | 4 | `frame_bytes` | `u32` total frame length including header, set, and signature; must equal the supplied slice length. |
| `130..136` | 6 | `reserved` | Must be zero. |
| `136..frame_bytes-64` | variable | `req_groups` | Exactly one canonical `R9IDSET\0` frame. |
| `frame_bytes-64..frame_bytes` | 64 | `signature` | Strict Ed25519 signature over bytes `0..frame_bytes-64` under `r9 mesh beacon sig\0`. |

Bounds and limits are owned by `crypto::beacon`:

- `BEACON_FIXED_LEN = 136`, `BEACON_SIG_LEN = 64`.
- Minimum set = 32-byte canonical empty `R9IDSET\0` frame; minimum frame = **232** bytes.
- Maximum set = **984** bytes with `BEACON_SET_LIMITS = Limits { bytes: 984, buckets: 52, containers: 94, members: 1_048_576, charge: 16_384 }`.
- Maximum frame = **1,184** bytes; maximum TBS = **1,120** bytes.
- Overlay encapsulation adds the 40-byte shim, so maximum overlay datagram = **1,224** bytes, within the 1,232-byte IPv6 minimum-MTU UDP payload; no IP fragmentation is required.

Decoders require exact magic, nonzero reserved bytes zero, valid address family, canonical class/instance text, nonzero node/domain/issuer/serial, exact header/set/frame lengths, one canonical `R9IDSET\0` frame decoded with `BEACON_SET_LIMITS`, and strict signature verification. Every one-bit flip is rejected. Emission fails closed if the configured `req_groups` frame exceeds 984 bytes; it is never truncated, hashed, or substituted.

### 3.3 Admission model

`req_groups` is a complete canonical `IdSet64` frame signed by the emitter. The present 32-byte empty frame means no group requirement. Admission is the full-width subset predicate:

```text
req_groups.is_empty() || req_groups ⊆ caller_granted_groups
```

Both sets are full-width 64-bit identity sets including values `0`, `63`, `64`, `8192`, `2^32+1`, `2^53+1`, and `u64::MAX`. There is no mask, truncation, hash, packing, or any-bit-overlap shortcut. The caller's granted set is resolved from the verified credential, not from the beacon; a valid credential may have a granted set larger than 984 bytes, and it remains full-width for local policy and service authorization. An oversized or noncanonical beacon set rejects the frame. Passing the pre-filter only admits projection and dial; service authorization occurs after the canonical Noise handshake and live RBAC/grant check.

### 3.4 Beacon signing key binding and custody

The Ed25519 beacon signing key is issuer-signed inside the leaf `R9MC` certificate at bytes `144..176` for `NODE` and `NODE|USER`. A certificate with a zero, noncanonical, or small-order key, nonzero reserved bytes `176..192`, or authority role mixing is rejected. The beacon carries only the complete leaf reference `(domain, issuer_id, serial:u64)` and node ID; verifiers obtain the key only from the verified leaf certificate. There is no unsigned key in the beacon and no X25519-to-Ed25519 derivation.

Factotum generates independent 32-byte X25519 (`!priv`) and Ed25519 (`!sign`) seeds from its CSPRNG for `key proto=mesh_id`; public attributes are `pub=` and `sign=`, and `/mnt/factotum/ctl` masks private attributes as `!priv?` and `!sign?`. Install (`cert=`) requires matching `pub=` and `sign=`, verifies the chain under the pinned root with fresh canonical CRL and epoch, and refuses mismatches without altering the existing identity. The only persistent copy of both seeds is the canonical protected `R9VAULT\0` / `mesh_id` profile entry with its digest-named companion credential verified at unlock. Seeds never enter Nix, command arguments, logs, public companions, enrollment files, or RPC replies, and transient copies are zeroized.

`proto=mesh_beacon_sign dom=<domain>` accepts one canonical TBS (136-byte header plus a 32..=984-byte set, i.e. `168..=1120` bytes) within the 4096-byte Factotum RPC boundary and validates its fields, domain, length, and canonical set. It requires exactly one enabled certified `mesh_id` for that domain whose leaf reference and node ID match the TBS and whose `!sign` matches the certificate-bound key, live-verifies chain/root/fresh CRL/epoch, and signs with `r9 mesh beacon sig\0`. There is no `!priv` fallback or signing oracle. The reply is `ok done <64-byte signature>`.

### 3.5 Enrollment proof of possession and rotation

Before an issuer binds a new beacon key, enrollment verifies a separate proof of possession under label `r9 mesh beacon key pop\0`. The signed message is 148 bytes:

| Offset | Size | Field |
|---:|---:|---|
| `0..16` | 16 | domain hash |
| `16..32` | 16 | node ID (must equal `node_id_from_pubkey(static_x25519_pub)`) |
| `32..64` | 32 | static X25519 public key |
| `64..96` | 32 | candidate beacon Ed25519 public key |
| `96..112` | 16 | issuing issuer ID |
| `112..114` | 2 | issuing issuer KID (`u16` LE) |
| `114..116` | 2 | reserved zero |
| `116..148` | 32 | single-use enrollment challenge nonce |

The signature is strict Ed25519 over the labeled 148-byte message under the candidate beacon key. The issuer checks domain, node ID, keys, issuer/KID, challenge freshness, and single-use tracking before allocating or signing a certificate. This proof is distinct from the enrollment confirmation `R9POP\0\0\0`.

Beacon signing-key rotation requires a new certificate with a new serial and a verified proof of possession. Old and new references are independent for the same node ID, and nonce/replay high-water state remains keyed by `(domain,node_id)` across rotation. Renewal follows canonical authority/pin rules; issuer rotation installs an authenticated successor pin or a new delegated parent certificate, and a key presented by a beacon or credential never replaces a pin.

### 3.6 Verifier trust inputs and fail-closed results

Before trusting a beacon, the verifier must hold independently provisioned local state:

1. Expected domain name and its 16-byte hash.
2. `RootPin { domain, AuthorityKey { issuer_id, kid, ed25519_pub } }` plus only explicitly authenticated retained pins for root rotation overlap.
3. A current complete canonical `VerifiedCrl` (`R9CRL\0\0\0`) verified under the active pin, admitted through `CrlState::publish`, and obtained via `CrlState::fresh(now)` at the trusted clock. A missing, stale, incomplete, or rolled-back list is rejection, never an empty clean state. The console-only stale exception never applies to discovery/beacon verification.
4. Exact canonical stored `R9CRED\0\0` bytes for the beacon's complete leaf reference and node ID from the local trusted credential store (Factotum peer keys or `/n/dom/<dom>/peers/<node>.cred`), with verified companion digest. The credential is never carried in the beacon or synthesized from its reference.
5. The exact bounded beacon frame.

Verification checks the full credential chain (leaf plus optional authority parent), parent/link issuer match, group ceiling, both leaf and parent full references in the fresh CRL, named-UID revocation for `NODE|USER`, epoch validity/floor, leaf node ID/reference/domain match, canonical `req_groups`, and signature under the certificate-bound key. Factotum replies `ok done ok`, `ok done revoked`, or `ok done bad`: missing/stale CRL, missing pin, missing credential, wrong/unknown domain, malformed syntax, and signature failures are `bad`; a validly signed frame whose leaf/parent reference, named UID, or validity floor fails is `revoked`. Fresh CRL admission rechecks every cached peer's leaf reference, optional parent reference, and UID and immediately prunes those failing.

## 4. Relay, overlay, and anti-replay behavior

- **Send limits:** only complete frames 232..=1,184 bytes are sent. Datagrams are not fragmented at the protocol layer and are never truncated or retried with another encoding.
- **UDP receive:** Plan 9 `/net/udp` headers are 52 bytes; the receive buffer is `52 + 1184 + 1 = 1237` bytes. A datagram is accepted only when the read is exactly `52 + frame_bytes` bytes and the payload length is 232..=1,184.
- **Overlay receive:** the receive buffer is `40 + 1184 = 1224` bytes. The 40-byte `MeshRouteHeader` shim has `dst_node[16]`, `src_node[16]`, `payload_len:u32`, `path_epoch:u16`, `lane:u8`, and `hop_limit:u8`. `payload_len` must equal the exact beacon frame length; a mismatch or payload outside 232..=1,184 rejects the datagram.
- **Duplicate cache:** keyed by `(domain, node_id, nonce)`, TTL `nonce_ttl_ms` (60 seconds divided by `meshscale`), bounded at 16,384 entries. Prune before insert; a full cache refuses new entries. The cache stores keys/timestamps, not unbounded payloads.
- **Relay re-emission:** after full authentication, a relay re-emits the **exact complete signed frame bytes** unchanged; it never edits, re-signs, truncates, or regenerates signed bytes. The signed `hop_limit` remains the sender's value; a frame with signed `hop_limit` zero is not relayed. Duplicate suppression uses the same cache key.
- **Overlay forwarding:** a relay decrements only the outer shim `hop_limit` with checked subtraction (dropped at zero), rebuilds the shim with unchanged payload, and re-emits the datagram. The maximum relayed frame is 1,184 bytes; actions carry bounded byte buffers, not fixed frame arrays.
- **Anti-replay:** the validator tracks the highest nonce per `(domain, node_id)` across credential changes and requires strict increase; duplicate or out-of-order frames are rejected.

## 5. Health, roaming, and revocation

At `meshscale=1`, beacon period is 5 seconds, unhealthy silence is 30 seconds, dead silence is 330 seconds, nonce/relay TTL is 60 seconds, and health probes run while unhealthy. `meshscale` is clamped to `1..=1000` and divides intervals with small minimums. `discover` accepts `--unhealthy-after` and `--dead-after` overrides (dead must exceed unhealthy).

| State | Trigger and actions |
|---|---|
| **Healthy** | A verified beacon has completed canonical Noise authentication and a grant is stored. `/srv` and `/n/dom` entries exist; replica health is `up`. |
| **Unhealthy** | Silence reaches the unhealthy threshold. Status becomes `unhealthy silence=<n>s`; replica is marked down; channel remains open; probes continue. A valid beacon restores healthy without a new discovery identity ceremony. |
| **Dead** | Silence reaches the dead threshold. Prune `/srv` and `/n/dom`, mark replica down, close channels for that node ID, and zeroize cached grants. |
| **Revoked** | A valid frame reporting a revoked full reference, named UID, or failed floor, or a fresh CRL recheck failure, immediately prunes the peer as in Dead. |
| **Roamed** | A newer verified beacon with a changed endpoint updates the peer endpoint and issues `rebind <mount_id> <fd>` to `/dev/mnt/ctl` or `#m/ctl`. |

Credential or leaf-reference change on an authenticated peer is not a rebind: discovery records a pending credential and issues a fresh canonical Noise/grant dial. Endpoint roaming may rebind a mount transport for the same credential (the kernel replays active handles over a fresh protected-profile transport session), but credential/reference change always requires a new discovery authentication ceremony; a new key with the same leaf reference is rejected because the certificate binds the key. An old channel remains usable only while its old credential still passes live chain/pin/fresh-CRL/revocation/policy checks.

`discover` refreshes the CRL from the path named by `mesh_crl` (default `/n/dom/<dom>/revoked.roar`) roughly once per second when its digest or mtime changes. It verifies the canonical complete CRL under the root pin with the source publication time, publishes it through `CrlState`, and re-evaluates every cached peer's leaf reference, parent reference, UID, and domain. A failure prunes the peer immediately; a stale CRL makes subsequent verification fail closed.

## 6. `discover` and `migctl` consumers

### 6.1 `discover` CLI and local policy

```text
discover [-d domain] [-m mount_id] [-p port] [-f factotum_rpc]
         [-P profile] [--unhealthy-after seconds] [--dead-after seconds]
```

Defaults: domain `mesh`, mount id `1`, port `9999`, RPC `/mnt/factotum/rpc`, profile `discover`. Mask and narrow-serial options (`-g`, `-s`, and mask names) are removed and fail explicitly. Local node ID and granted `IdSet64` derive from the verified local credential in `/mnt/factotum/ctl` (or `/n/dom/<dom>/peers` digest companion), with root pin from `mesh_ca` (`issuer=`, `kid=`, `pub=`, `epoch=`) and CRL path from `mesh_crl`. If the pin or CRL is unavailable or invalid, local groups are empty (only empty `req_groups` frames pass) and CRL refresh is disabled; if only the credential is unavailable, local groups are empty while the CRL watch remains active. Post-auth service authorization is still mandatory. `discover` syncs stored peer credentials from Factotum `mesh_peer`/`mesh_id` `cred=` lines and `/n/dom/<dom>/peers/*.cred` before validation. Its full Wire validator checks frame bounds, domain, address family, canonical set, Factotum verification (`ok`/`revoked`/`bad`), exact stored credential match, signature recheck, and `(domain,node_id)` replay.

### 6.2 `beacon` CLI and identity

```text
beacon [-r class:instance] [-p port] [-g gid]... [--req-groups hex]
       [-d domain] [-h hop_limit] [--node hex --issuer hex --serial u64]
```

Defaults: class `gpu`, instance `compute`, port `564`, empty `req_groups`, domain `mesh`, hop limit `4`. `-g` is repeatable canonical decimal GIDs; `--req-groups` is lowercase hex of one exact canonical `R9IDSET\0` frame and is mutually exclusive with `-g`. `--node`, `--issuer`, and `--serial` must be supplied together and match the enabled certified `mesh_id` credential for the domain when present. Removed mask/narrow-serial flags fail explicitly. The broadcaster prints node, domain, issuer, serial, class/instance, port, `req_groups` byte length, meshscale, local endpoint, and each emitted nonce/epoch/endpoint; it never prints private keys.

### 6.3 `migctl` peer descriptors

Migration peers are described as files named by 32-lowercase-hex node ID under `/n/dom/<dom>/services/cpu/mig/`. Required keys are `node=`, `domain=`, `issuer=`, `serial=` (canonical decimal `1..=u64::MAX`), and `req_groups=` (exact canonical `R9IDSET\0` frame in lowercase hex). `parent_issuer=` and `parent_serial=` are optional and must appear as a pair. `arch=`, `ram_free_mb=`, `venus=`, `vm=`, and status files retain their meanings. Old mask keys, narrow serials, and legacy bare CRL forms are rejected. `migctl` loads the canonical complete verified CRL under the root pin and enforces the same full-width subset predicate and the same leaf/parent full-reference revocation checks; a revoked or stale-CRL candidate is never selectable.

## 7. Verification and venue boundaries

### 7.1 Host tests and fixtures

Host suites cover the canonical implementation:

- `crypto` beacon integration tests (including exact constants, golden frames, frame bounds 232/1,184, every-bit tamper on min/ordinary/max frames, old-encoding rejection, and `BeaconKeyPop`) plus identity/credential/CRL tests.
- `beacon` crate unit/integration tests (15 unit + 6 integration in the cutover record) covering parsing, defaults, end-to-end signed frames, wire bounds, bit-flip rejection, old-format rejection, and credential-derived identity.
- `discover` unit/main tests (20 lib + 5 main in the cutover record) covering golden frames, bit-flip rejection, full-width subset admission with boundary GIDs, relay cache and exact-byte forwarding, overlay shim validation/decrement, health/unhealthy/dead transitions, roaming rebind, revocation pruning, and canonical CRL reload.
- Factotum sign/verify tests (canonical credential binding, `!sign` ownership and no `!priv` fallback, PoP, fresh CRL/root/domain fail-closed, key rotation/revocation behavior) and `migctl` descriptor/selector tests.

The `domstate` discovery contract in §2.4 is frozen by the 06-16 contract only. No `domstate` service, Raft core, replica deployment, discovery fixture, or host test for `domstate` exists yet, so no host evidence exists for the `domstate` resource class/instance, RBAC scope, persisted endpoints, membership, or quorum behavior. The host suites and fixtures below cover only the current beacon/dial/admission stack.

The fixture generator is `gates/mesh/discovery-fixtures.sh` (calling `migctl` example `mesh_fixture init`), producing the canonical artifacts under `gates/mesh/discovery-fixtures/`: `ca.line`, `dom.psk`, node IDs, `R9CRL\0\0\0` revocation lists, `R9CRED\0\0` leaf credentials, full-width `mig/*` descriptors, `srv/*.status` files, and golden beacon files (`golden-signer.hex`, `golden-req-groups.hex`, `golden-tbs.hex`, `golden-beacon.hex`). These fixtures exercise the canonical 984-byte set / 1,184-byte frame bounds.

### 7.2 Live and other venues

`nix/gates/mesh-discovery-a64.sh` and `nix/gates/mesh-discovery-x64.sh` carry two-guest QEMU drivers (`gates/mesh/two-vm-discovery.expect`, `discovery-a.tail`, `discovery-b.tail`) for Node A exporter/beacon and Node B mount/discover over a stream link, asserting `/srv`, `/n/dom`, staged health transitions, roaming rebind, and canonical CRL prune. Their scripts explicitly note that the live gate still requires Factotum protected-profile/pending `mesh_id` installation and guest-side CRL staging outside the fixture script before it can pass, and **no canonical pass is claimed here**; these gates have not been rerun against the canonical artifacts.

Accordingly:

- **Host evidence:** present for codecs and state machines of the current discovery stack as listed above; none exists for `domstate`.
- **`domstate` service:** contract frozen by the 06-16 contract only; no host, QEMU, minimega, or physical implementation or venue evidence exists. `domstate` venue rows remain unrun/skipped and are not promoted from discovery host results.
- **Composed/QEMU:** fixture generation and gate scripts are implemented, but live canonical success remains pending. Direct two-guest evidence from earlier implementations is historical and does not transfer.
- **Minimega:** the discovery suite in the minimega experiment catalog is a planned oracle, not a recorded canonical run.
- **Physical:** no physical radio or hardware discovery evidence is claimed.
- **Multi-hop:** relay/overlay behavior is host-tested at the state-machine/action level; full multi-hop shim forwarding is not claimed as live evidence.

Supporting design rationale and the frozen contract are recorded in the [canonical mesh and RBAC contract](../.planning/CANONICAL-MESH-RBAC-CONTRACT.md) and [cutover execution record](../.planning/CANONICAL-MESH-RBAC-EXECUTION.md). The contract's beacon section resolves the prior beacon trust and admission questions; this page describes the resulting implementation.

## Plan 06-19 discovery boundary (host evidence)

`domstate` persists the authority-signed static membership endpoints and treats discovery/projection beacons as hints only; the service `DiscoveryState` in `sys/src/libstd_r9/examples/domstate/src/service.rs` keeps resolving persisted membership endpoints through a discovery outage. Authenticated service admission checks are modeled at the API boundary; the native daemon's live Noise/CRL listener wiring and four-VM witness gate remain explicitly unrun/unclaimed in plan `06-19`'s host stop.
