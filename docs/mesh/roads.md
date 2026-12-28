# Roads federated identity

> **Status:** Current implementation; host-tested authority/verifier core with important live-deployment boundaries.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** `roads` trust tiers, flat leaves, FROST issuance, proof of possession, pairwise credentials, domain-side ceilings and UID mapping, service records, revocation, and defederation.

`roads` lets independent domains authenticate one another's users and gateways without merging their root keys or treating external claim bits as local permissions. A `roads` authority proves identity and claims; each receiving domain still decides local roles, resource limits, and revocation policy.

Current sources:

- [`r9-roads`](../../sys/src/lib/r9-roads/src/lib.rs): provider registry, tier policy, certificate/CRL verification, active-capability checks, and RBAC bridge.
- [`roadssrv`](../../sys/src/libstd_r9/examples/roadssrv/src/lib.rs): flat-leaf records, PoP/pairwise registry, FROST coordinator, CRL publisher, and synthetic 9P VFS.
- [Federated identity specification](../r9-roads-federated-identity-spec.md) and [`roadssrv` design](../r9-roadssrv-daemon-design.md).
- [RBAC and quotas](rbac-and-quotas.md) for local policy evaluation and the CRL-versus-policy sequences.

## Trust tiers and resource amplification

`r9-roads::Tier` classifies a credential before RBAC grants anything. `tier_policy` then bounds the kinds of server state available to that class.

| Tier | Credential path | Stateless capabilities | Stateful handles | `QTLEASED` | Permission boundary |
|---|---|---:|---:|---:|---|
| **0 — Anonymous** | No certificate or an empty certificate | Yes | **No** | **No** | `WALK | READ | STAT | STREAM`, further narrowed by the anonymous RBAC/quota ceiling |
| **1 — RoadsVerified** | Enabled trusted provider, valid flat `roads` leaf, revocation checks pass | Yes | Yes | Yes | Up to `ALL_V1`, then claim mapping, local RBAC, provider ceilings, and quotas |
| **2 — DomainNative** | Certificate for the local domain | Yes | Yes | Yes | Up to `ALL_V1`, then native RBAC and quotas |
| **Untrusted** | Unknown/disabled provider, forbidden authority bit, or unsupported certificate | No | No | No | Empty mask |

The anonymous resource policy is deliberately stronger than “anonymous writes are denied”: the current tier policy allocates no stateful handles and no leased cache contracts at all. The default anonymous quota profile also has `max_stateful_fids = 0`.

A correctly signed but unregistered `roads` principal is not automatically a native user. It receives only whatever default/claim-mapped roles the local policy allows. The permission harness demonstrates an explicitly configured guest-attenuation path for this case; it is not an implicit elevation to Tier 2.

Anonymous and verified sessions can coexist on the same authenticated transport architecture. Optional in-band step-up from anonymous to a verified identity remains a protocol/design workflow, not evidence of a deployed public `roads` gateway.

## Flat leaves, not federated sub-CAs

Every `roads` certificate is the standard 152-byte `MeshCert`; the signed TBS is bytes `0..88`, followed by a standard 64-byte Ed25519 signature. Two leaf profiles exist:

| Profile | `cert_flags` | `principal_uid` | Purpose |
|---|---|---:|---|
| User | `NODE | USER` (`0x03`) | Nonzero, not `ANON_UID` | Provider-scoped user identity and 64-bit external claims |
| Domain gateway | `NODE` (`0x01`) | 0 | Binds a gateway's static X25519 key and `NodeId` for authenticated first contact |

`AUTHORITY` (`0x04`) is forbidden at issuance and at domain ingress, even if the certificate has a valid signature. A `roads` authority therefore cannot delegate a subordinate CA into a participating domain. The enrollment bundle remains 500 bytes with no appended sub-CA key; its reserved sub-CA area must be zero.

Verification checks provider enablement, exact key ID, domain hash, certificate version, epoch bounds, nonzero serial, static-key/`NodeId` binding, signature, and upstream/local revocation. User verification additionally requires exact `NODE | USER` flags and a nonzero, non-anonymous UID. Gateway verification requires a NODE-only credential with UID zero.

A gateway certificate and its endpoint information let a client learn the responder's static key before Noise `Msg1`; this replaces a WebPKI/TLS wrapper, not the Noise proof itself.

## FROST co-signing

`roadssrv` supports both a single-operator Ed25519 signer and RFC 9591 `FROST(Ed25519, SHA-512)` threshold signing. Threshold configuration requires `2 <= k <= n <= 16` in the coordinator. The coordinator holds the group public key and operator verifying shares, not the operators' private signing shares.

A ceremony has two rounds:

1. Each selected authenticated operator submits a 66-byte nonce commitment. At `k`, the coordinator freezes that participant set and the round-two package; late commitments cannot join.
2. Each frozen participant submits a 34-byte signature share. Duplicate, replayed, out-of-set, or forged shares fail closed. A forged share aborts the ceremony and identifies the culprit when verification can determine it.

Only a complete accepted set aggregates to a normal 64-byte Ed25519 signature. Existing `MeshCert` and `SignedCrlHeader` verifiers need no FROST-specific verification path. Completed ceremonies are consumed once, and a staged CRL cannot finalize behind the active `crl_seq`.

### Issuance and activation sequence

This diagram combines the current host-tested threshold issuance and PoP registry paths. It is not a claim that a multi-operator networked authority has been deployed in QEMU or on physical infrastructure.

```mermaid
sequenceDiagram
    participant U as Enrolling user
    participant A as roadssrv coordinator
    participant O1 as Operator 1
    participant O2 as Operator 2
    U->>A: Claim and fresh static X25519 public key
    A->>A: Construct flat-leaf TBS without AUTHORITY
    A->>O1: Certificate proposal
    A->>O2: Certificate proposal
    O1->>A: 66-byte round-one commitment
    O2->>A: 66-byte round-one commitment
    A->>A: Freeze 2-of-n set and round-two package
    O1->>A: 34-byte verified signature share
    O2->>A: 34-byte verified signature share
    A->>A: Aggregate standard Ed25519 signature
    A-->>U: 152-byte leaf and 500-byte enrollment bundle
    U->>A: Complete Noise proof of possession
    A->>A: Check key, UID, serial, and deadline, then mark ACTIVE
    Note over U,A: Missing or expired PoP revokes only the squatted serial, not the applicant UID
```

## Proof of possession and anti-squatting

Issuance stages a serial in `PENDING_POP`; a certificate alone does not activate the registry entry. The 56-byte `R9POP01` notification carries serial, principal UID, proven X25519 public key, and handshake epoch. Activation requires the staged key and expected UID to match and must occur before the serial's deadline. The default PoP window is 15 minutes.

The cryptographic proof comes from completing the Noise handshake with the private key corresponding to the certified static key. A public X25519 value or claim by itself is not proof of possession. Private keys remain with the user's factotum in the enrollment design.

If the deadline passes, the registry marks only that serial `ExpiredSquatted`; CRL publication can revoke the serial without burning the applicant's UID. The UID can be invited again. Bad ticket MACs do not consume a ticket, valid tickets burn exactly once, and duplicate serials fail closed.

The synthetic `/mnt/roads` VFS exposes `claim`, `pop`, `crl`, `status`, `issue_pairwise`, and `frost/...`. Its attach `uname` is only a host-side session label: the source explicitly leaves authentication to the enclosing transport. A production deployment must not treat that string as an authenticated identity.

## Pairwise domain-scoped credentials

Portable certificates deliberately provide a stable `(roads_hash, roads_uid, serial_id)` for audit and per-principal policy. Pairwise credentials instead use a fresh static key and serial with `principal_uid = 0`, limiting cross-site correlation by key, `NodeId`, or UID.

The authority requires an active, non-pairwise master credential before issuing a pairwise leaf. Its vault retains the master-to-pairwise-serial mapping. Revoking the master collects the master serial and every pairwise serial into the same revocation batch.

**Current boundary:** pairwise issuance, PoP bookkeeping, and vault revocation are implemented and host-tested, but the generic `r9-roads::verify_federated_cert` user-ingress function rejects UID zero as `InvalidPrincipalUid`. The VFS test pins that rejection. Pairwise certificates must not be described as accepted by the ordinary federated-user ingress today; a separate verified pairwise profile/integration is still required.

## Domain-side ceilings and UID partition

External claims never pass directly into a local `CapGrant` as local group membership.

1. Look up the provider by `roads_hash` and verify the flat leaf and revocation state.
2. Compute `effective_claims = cert_claims & allowed_groups64_ceiling`.
3. Resolve those filtered claims through local provider defaults, claim-to-role mappings, explicit memberships, and overrides.
4. Intersect effective permissions and projected local groups with the provider ceilings; apply quota ceilings afterward.

This preserves containment even if a `roads` signing key is compromised: claims outside the configured ceiling cannot activate local roles, and role/direct-allow mistakes cannot exceed `allowed_perm_ceiling`. Delegated sub-authority credentials must likewise remain inside their delegated trust bitmask; an external authority bit is never an escalation path.

Federated local UIDs occupy `0x8000_0000..=0xFFFF_FFFE`; native UIDs remain below `0x8000_0000`, and `0xFFFF_FFFF` is reserved for anonymous. `derive_federated_local_uid` uses keyed BLAKE3 over provider slot and provider UID, avoiding native file-owner collisions and the anonymous sentinel.

There are two deliberate derivations in the current stack:

- `r9-roads::verify_federated_cert` derives its ingress value using the **provider** domain hash.
- `domctl`'s signed policy compiler derives each principal row's `mapped_local_uid` using the **local serving-domain** hash.

Both remain in the federated partition, but they need not produce the same number. The file server uses the signed policy row for the caller mapping; changing either derivation requires a signed-policy and wire-compatibility decision, not an ad hoc “fix.”

Serial and UID revocation sets are also provider-scoped. Equal numeric values from different `roads` authorities must never share one global bitmap.

## Service records and directories

The federated identity specification defines this public authority layout:

```text
/n/dom/<roads>/
  ca.pub
  manifest
  revoked.roar
  domains/<member_domain>/<gateway>.cert
  domains/<member_domain>/endpoints
  services/<res_class>/<res_instance>/<domain>!<node_hex>
```

A participating domain mirrors provider artifacts under:

```text
/n/dom/<local_domain>/federation/
  <roads>.pub
  <roads>.revoked.roar
  <roads>.deny.roar
```

The current `SignedServiceRecord` codec is a 256-byte record: 192-byte TBS plus a 64-byte signature under `"r9 roads svc sig"`. It binds gateway serial and `NodeId`, roads/member domain hashes, required claims, publication/expiry epochs, port, resource class/instance, dial endpoint, and tags. Verification enforces exact length, version, zero reserved bytes, signature, and expected `roads_hash`.

**Current boundary:** the signed record and single-operator signing round trip are implemented. The generic `AuthoritySigner` refuses service-record signing in threshold mode, and the current `RoadsVfs` does not project the full `/n/dom/<roads>/services/` directory. Cross-domain union-mount discovery, soft-mount degradation, and threshold-signed service publication therefore remain integration work rather than live service-directory evidence.

The `roadssrv` binary itself is currently a provisioning CLI (`ca-pub` and single-operator `sign-crl`); the richer authority namespace is a library VFS. Do not infer a running production authority daemon from the presence of these types.

## Revocation and defederation

Three distinct scopes cut off access without revoking unrelated users or requiring pooled transport teardown:

| Scope | Artifact and authority | Live check |
|---|---|---|
| Global user revocation | Provider `revoked.roar`, signed by the `roads` operator or FROST quorum | New ingress and existing provider/serial/UID capability checks fail |
| Single-user domain ban | Local `<roads>.deny.roar`, controlled by the local domain | Same checks fail only in that domain; other domains still trust the credential |
| Full provider defederation | Local signed RBAC/provider configuration with `enabled = false` and a new `policy_seq` | Provider-disabled new ingress and empty-permission re-evaluation on existing sessions |

A CRL image is a 144-byte `SignedCrlHeader` followed by serial and UID Roaring bodies. It binds domain hash, issuer key, `crl_seq`, `min_valid_epoch`, body lengths/digest, and signature. Mirrors reject stale sequences and malformed bodies. `CrlMirror::check_cert_epoch` can also reject certificates whose `valid_from` predates the CRL emergency floor.

For active capabilities, `check_active_cap_token` checks provider enablement, nonzero serial, non-anonymous UID, upstream revocation, and local denial. Master revocation can include all vaulted pairwise serials. These are identity checks, not RBAC role edits; `crl_seq` and `policy_seq` are independent. See the [CRL propagation](rbac-and-quotas.md#crl-propagation-is-not-an-rbac-policy-update) and [defederation](rbac-and-quotas.md#defederation-sequence) sequences.

CRL mirrors carry `fetched_at_sec`. With `crl_fail_closed = true`, `verify_crl_mirror` rejects a mirror whose age exceeds `max_crl_staleness_sec`. With it false, current code accepts the last verified mirror without that staleness rejection. The specification's optional `softGrace` language about an additional absolute grace ceiling is not a separate current algorithm and should not be claimed as such.

Current code represents provider state in both `r9-rbac::ProviderRecord` and `r9-roads::TrustedProvider`. Each has an independent `enabled` field in the library; deployment wiring must update them coherently when defederating. The `domctl rbac provider-disable` path changes the signed RBAC record, not the upstream CRL.

## Host evidence versus live status

| Area | Current host evidence | Live/evidence boundary |
|---|---|---|
| Flat leaves and tiers | Local `roadssrv` manifest run: 28/28 tests passed, covering issuance, strict records, tier verification, VFS, and negative cases | No public multi-domain gateway deployment is claimed |
| FROST | 2-of-3 and 3-of-5 certificate/CRL ceremonies verify as standard Ed25519; forged/replayed/short-quorum cases fail closed | All ceremonies are in-process host evidence, not a distributed operator venue |
| PoP and pairwise | Activation, anti-squat expiry, active-master requirement, vault-wide revocation, and UID-zero ingress rejection are tested | Pairwise issuance is not ordinary user-ingress acceptance |
| Federation and revocation | Local permission harness: 14/14 passed, including three federation tests for high-partition UID mapping, guest attenuation, and FROST-signed CRL denial at ingress and on an active capability | No full `roadssrv` QEMU, minimega, or physical federation scenario has run |
| Service records | Single-operator signed 256-byte record round trip and tamper rejection | No threshold service-record signing or live categorical service directory |
| Other live evidence | The mesh-telemetry ledger records aarch64 HVF discovery/roaming plus CRL-driven service pruning twice | That is useful live CRL/discovery evidence, but it is not a full `roadssrv` federation, FROST, or defederation gate |
| Remaining venues | Native host tests are reproducible with the commands below | x86_64 `roadssrv` QEMU, minimega, physical hardware, and wide-area revocation propagation remain unproven |

Reproduction commands:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/roadssrv/Cargo.toml
cargo test --manifest-path tools/perm-suites/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
```
