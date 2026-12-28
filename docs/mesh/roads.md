# Roads federated identity

> **Status:** Current implementation; host-tested authority/verifier core with explicit deployment boundaries.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source.
> **Scope:** `roads` trust tiers, canonical flat leaves and credentials, FROST issuance, activation proof, pairwise credentials, domain-side ceilings and full-width projections, service records, revocation, and defederation.

`roads` lets independent domains authenticate one another's users and gateways without merging their root keys or treating external claims as local permissions. A `roads` authority proves identity and full-width group claims; each receiving domain still decides local roles, permissions, projections, and revocation policy through its own signed `R9RBAC\0\0` policy.

Current sources:

- [`r9-roads`](../../sys/src/lib/r9-roads/src/lib.rs) and [`wire.rs`](../../sys/src/lib/r9-roads/src/wire.rs): trusted-provider registry, tier policy, canonical credential and CRL verification, activation-proof and service-record namespaces, and the bridge into `r9-rbac`.
- [`roadssrv`](../../sys/src/libstd_r9/examples/roadssrv/src/lib.rs): [`types.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/types.rs), [`vfs.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/vfs.rs), [`signing.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/signing.rs), [`frost.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/frost.rs), [`crl_publisher.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/crl_publisher.rs), and [`pop_registry.rs`](../../sys/src/libstd_r9/examples/roadssrv/src/pop_registry.rs).
- [Federated identity design specification](../r9-roads-federated-identity-spec.md) and [`roadssrv` design](../r9-roadssrv-daemon-design.md) for historical rationale; their byte/format examples are superseded by this page and the current source.
- [RBAC and quotas](rbac-and-quotas.md) for local policy evaluation, projections, quotas, and the CRL-versus-policy sequences.

## Trust tiers and resource policy

`r9-roads::Tier` classifies a verified canonical certificate before RBAC grants anything. `tier_policy` then bounds the server state available to that class.

| Tier | Credential path | Stateless capabilities | Stateful handles | `QTLEASED` | Permission boundary |
|---|---|---:|---:|---:|---|
| **0 — Anonymous** | No verified certificate | Yes | **No** | **No** | `WALK | READ | STAT | STREAM` (`0x0001 | 0x0002 | 0x0040 | 0x0800`), further narrowed by the explicit anonymous RBAC/quota policy |
| **1 — RoadsVerified** | Enabled trusted provider, valid canonical `R9CRED\0\0` leaf, revocation checks pass | Yes | Yes | Yes | All 13 defined permission bits (`0x1FFF`), then local roles, claims, provider permission/group ceilings, projections, and quotas |
| **2 — DomainNative** | Canonical credential for the local serving domain | Yes | Yes | Yes | All 13 defined permission bits, then native local RBAC and quotas |
| **Untrusted** | Unknown or disabled provider, forbidden `Authority` leaf, or malformed/unsupported credential | No | No | No | Empty mask |

`classify` checks an `Authority` subject first and returns `Untrusted`; a matching local domain is `DomainNative`; a certificate whose domain matches an enabled trusted provider is `RoadsVerified`; everything else is `Untrusted`. A signature alone never grants a tier permission beyond `tier_policy`.

The anonymous policy deliberately allocates no stateful handles and no leased cache contracts at all; the canonical default anonymous quota profile also has `max_stateful_fids = 0`. `anonymous_filter` intersects requested masks with the Tier-0 ceiling so an ACL mask cannot grant Tier-0 stateful writes or leases.

A correctly signed but unregistered `roads` principal is not automatically a native user and has no implicit default-role guest path. A verified foreign identity is admitted only when the local signed policy has an explicit PrincipalTable row for its `(provider_slot, origin uid)` and the policy maps it through its projection table; an absent row is denied. Explicit anonymous or explicitly configured guest policy is the only Tier-0 path.

## Canonical flat leaves and credentials

Every `roads` identity is a canonical 256-byte `R9MC` certificate carried inside an `R9CRED\0\0` credential. The signed certificate prefix is 192 bytes under `r9 mesh cert\0`, followed by a 64-byte Ed25519 signature. A direct credential carries one `R9MC[256] || R9IDSET\0` pair and is at most 65,808 bytes; delegated credentials are not issued as `roads` flat leaves.

| Subject / role | Purpose | Principal fields |
|---|---|---|
| `User` (`NODE | USER`) | Provider-scoped user identity with full-width origin UID and `R9IDSET\0` group grant | `uid` is a full-width nonzero `Uid`; group commitment binds the exact group set |
| `Node` gateway | Binds a gateway static X25519 key and `NodeId` for authenticated first contact | `uid` is zero/absent; `principal_uid()` is none |
| `Node` pairwise | Unlinkable `roads`-issued sub-credential (see below) | `uid` is zero/absent; linked in the authority's vault to its master UID |

The canonical `R9MC` layout is:

- `0..4` magic `R9MC`; byte `4` reserved zero; byte `5` role flags (`NODE=1`, `NODE|USER=3`, `AUTHORITY=4`).
- `6..8` issuer KID; `8..10` subject KID for authorities; `10..12` valid-from epoch; `12..14` expires epoch; `14..16` reserved zero.
- `16..32` domain; `32..48` issuer ID; `48..56` full-width serial `u64` (nonzero); `56..64` full-width UID `u64` (user only, otherwise zero); `64..80` node ID; `80..112` static X25519 public key.
- `112..144` group commitment `BLAKE3("r9 mesh groups\0" || domain || exact canonical R9IDSET\0 frame)`; `144..176` issuer-signed Ed25519 beacon signing key (required nonzero for `NODE` and `NODE|USER`, never derived from the X25519 key); `176..192` reserved zero. For an `Authority` certificate, `144..160` is delegated subject issuer ID and `160..192` subject Ed25519 public key; an authority is a parent only and is never accepted as a gateway or user leaf.

`AUTHORITY` is forbidden at `roads` issuance (`to_tbs_bytes` refuses it), at ordinary federation ingress (`verify_federated_cert` and `verify_domain_gateway` return `AuthorityFlagForbidden`), and in FROST signing. A `roads` authority therefore cannot delegate a subordinate CA into a participating domain.

Verification checks provider enablement, exact issuer ID and KID, domain hash, certificate role/subject, epoch validity bounds, nonzero serial, static-key/`NodeId` binding, beacon-key presence/binding, signature under the pinned provider root, group-set commitment/limits, and upstream/local revocation for both the leaf certificate reference and (for a user) the full-width UID. User verification requires `Subject::User` with a nonzero UID; gateway verification requires `Subject::Node`. A gateway credential is rejected as a user credential with `MissingUserRole`, and a user credential is rejected as a gateway with `MissingGatewayRole`.

The canonical public enrollment bundle is `R9ENROL\0` (root pin, epoch, PoP TTL, user credential, gateway credential) with no appended sub-CA key.

A gateway certificate and its endpoint information let a client learn the responder's static key before Noise `Msg1`; this replaces a WebPKI/TLS wrapper, not the Noise proof itself.

## FROST co-signing

`roadssrv` supports both a single-operator Ed25519 signer and RFC 9591 `FROST(Ed25519, SHA-512)` threshold signing. The coordinator requires `2 <= k <= n <= 16`, holds the group public key and operator verifying shares, and never stores operators' private signing shares. Key-generation dealer material is confined to tests and provisioning tools; the daemon holds a `PublicKeyPackage`.

A ceremony has two rounds:

1. Each selected authenticated operator submits a 66-byte nonce commitment (`operator_id_le[2] || hiding[32] || binding[32]`). At `k`, the coordinator freezes that participant set and the round-two signing package; late commitments cannot join.
2. Each frozen participant submits a 34-byte signature share (`operator_id_le[2] || share[32]`). Duplicate, replayed, out-of-set, identifier-mismatched, short-quorum, or forged shares fail closed. A forged share aborts the ceremony and reports the culprit when verification identifies it.

Only a complete accepted set aggregates to a normal 64-byte Ed25519 signature. Canonical `R9MC` credential and `R9CRL\0\0\0` verifiers need no FROST-specific path. Completed ceremonies are consumed once, and a staged CRL cannot finalize behind the active `crl_seq`. The FROST signing-package transport magic is `R9FRST\0\0`; the aggregate signature is verified under the same `r9 mesh crl\0` or `r9 mesh cert\0` domain label as a single-operator signature.

### Issuance and activation sequence

This diagram describes the current host-tested threshold issuance and PoP registry paths. It is not a claim that a multi-operator networked authority has been deployed in QEMU or on physical infrastructure.

```mermaid
sequenceDiagram
    participant U as Enrolling user
    participant A as roadssrv coordinator
    participant O1 as Operator 1
    participant O2 as Operator 2
    U->>A: 80-byte ClaimRequest and fresh static X25519 key
    A->>A: Construct flat R9MC leaf without Authority
    A->>O1: Certificate proposal (192-byte TBS + r9 mesh cert\0)
    A->>O2: Certificate proposal (192-byte TBS + r9 mesh cert\0)
    O1->>A: 66-byte round-one commitment
    O2->>A: 66-byte round-one commitment
    A->>A: Freeze 2-of-n set and R9FRST signing package
    O1->>A: 34-byte verified signature share
    O2->>A: 34-byte verified signature share
    A->>A: Aggregate standard Ed25519 signature
    A-->>U: Canonical R9CRED\0\0 leaf and R9ENROL\0 bundle
    U->>A: Canonical 100-byte R9POP\0\0\0 activation proof
    A->>A: Check domain, issuer, serial, UID, epoch, and key, then mark ACTIVE
    Note over U,A: Missing or expired PoP revokes only the squatted serial, not the applicant UID
```

## Activation proof and anti-squatting

Issuance stages a serial in `PENDING_POP`; a signed credential alone does not activate the registry entry. The canonical activation proof is the 100-byte `R9POP\0\0\0` record:

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | magic | `R9POP\0\0\0` |
| `8..24` | `domain_hash` | Nonzero provider domain hash |
| `24..40` | `issuer_id` | Nonzero issuer ID |
| `40..48` | `serial_id` | Nonzero `u64` serial |
| `48..56` | `principal_uid` | Full-width master/origin `Uid` |
| `56..58` | `handshake_epoch` | `u16` handshake epoch |
| `58..64` | zero[6] | Required zero |
| `64..80` | `node_id` | Derived from the proven X25519 public key |
| `80..100` | `proof_tag` | `BLAKE3("r9 roads activation pop\0" || proven_x25519_pub)[0..20]` |

`proves_key` requires a nonzero X25519 key whose derived node ID and 20-byte proof tag both match. Activation requires the proof's domain, issuer, serial, UID, and X25519 key to match the staged record and must occur before the serial's deadline. The default PoP window is 15 minutes (`DEFAULT_POP_WINDOW_MS = 900000`).

The cryptographic proof comes from completing the Noise handshake with the private key corresponding to the certified static key. A public X25519 value or a claim by itself is not proof of possession. Private keys remain with the user's factotum/enrollment side.

If the deadline passes, `sweep_expired_pending_pop` marks only that serial `ExpiredSquatted`; CRL publication can revoke the serial without burning the applicant's UID, and the UID can be invited again. Enrollment tickets burn exactly once, bad ticket MACs do not consume a ticket, and duplicate serials fail closed.

The synthetic `/mnt/roads` VFS exposes `claim`, `pop`, `crl`, `status`, `issue_pairwise`, and `frost/...`. Its attach `uname` parser accepts `roads-master:<uid>:<serial>`, `roads:<uid>`, or a bare canonical decimal UID and otherwise becomes anonymous; these are host-side session labels only, and the source explicitly leaves authentication to the enclosing transport. A production deployment must not treat that string as an authenticated identity.

## Pairwise domain-scoped credentials

Portable user credentials provide a stable `(roads_hash, roads_uid, serial_id)` for audit and per-principal policy. Pairwise credentials instead carry `Subject::Node` (no user UID), a fresh static key and serial, and a fresh `R9MC` group commitment, limiting cross-site correlation by key, `NodeId`, or UID.

The authority requires an active, non-pairwise master credential before issuing a pairwise leaf: `issue_pairwise` verifies the session UID and serial against the active master record and copies the master's group set. Its vault retains the master-to-pairwise-serial mapping. Revoking the master collects the master serial and every pairwise serial into the same canonical `R9CRL\0\0\0` batch and revokes the master UID.

**Current boundary:** pairwise issuance, PoP bookkeeping, and vault revocation are implemented and host-tested, but ordinary federated-user ingress (`verify_federated_cert`) accepts only `Subject::User` and rejects pairwise `Subject::Node` credentials with `MissingUserRole`. Pairwise credentials must not be described as accepted by ordinary user ingress today; a separate verified pairwise profile and integration remain open.

## Domain-side ceilings, projections, and RBAC

External claims never pass directly into local permissions or group membership. The local signed `R9RBAC\0\0` policy is the sole authority for local authorization:

1. Look up the provider by its domain hash and verify the canonical credential, issuer, role, epoch bounds, key binding, and revocation state through `r9-roads`.
2. The provider record in the signed policy supplies `group_ceiling: IdSet64`, `allowed_perm_ceiling`, `enabled`, `crl_fail_closed`, `max_crl_staleness_sec`, and default roles.
3. A verified user must have a PrincipalTable row keyed by `(provider_slot, origin uid)`. That row supplies `mapped_uid` (full-width serving UID), `projected_groups: IdSet64`, folded roles, and overrides. An absent row is denied.
4. Effective serving groups are `provider.group_ceiling ∩ principal.projected_groups` applied to local `Gcred`, or for a foreign provider the serving GIDs reached by `ProjectionTable` rows from origin GIDs in `Gcred` that are also in `allowed` as defined in [RBAC and quotas](rbac-and-quotas.md).
5. Provider defaults, `groupClaims` (a serving GID plus required group-set conjunction), explicit principal roles, and direct overrides determine active roles; `allowed_perm_ceiling` intersects the final permission mask; quotas are evaluated and met afterward.

The group ceiling and projected allowlist are limits, never grants. A foreign provider projection must be explicit: equal numeric origin and serving GIDs have no implicit relation, and numeric coincidence cannot activate a claim. Projections are foreign-only (slot `0` forbidden), and a source GID cannot select multiple serving GIDs. This preserves containment even if a `roads` signing key is compromised: claims outside the ceiling cannot activate local roles, and role/direct-allow mistakes cannot exceed the provider permission ceiling.

There is no hash-derived federated local UID, high-bit UID partition, numeric anonymous sentinel, or transient guest row. Every local mapping is an explicit full-width `Uid` bound to a serving `R9US` directory user row and signed into the policy's `R9GROUP\0` directory block. Serial and UID revocation sets are provider-scoped and issuer-qualified: equal numeric serials or UIDs from different `roads` authorities never share one global set.

## Service records and directories

The historical federation design describes an authority layout:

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

The canonical `SignedServiceRecord` codec is variable length: a 192-byte header, one canonical `R9IDSET\0` required-groups frame, then a 64-byte Ed25519 signature under `r9 roads svc sig\0` (minimum 288 bytes). The header is:

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | magic | `R9RSVC\0\0` |
| `8..10` | zero[2] | Reserved zero |
| `10..18` | `gateway_cert_serial` | `u64` gateway serial |
| `18..22` | `frame_len` | Exact `R9IDSET\0` frame byte length |
| `22..24` | `published_epoch` | `u16` |
| `24..26` | `expires_epoch` | `u16` |
| `26..28` | `port` | `u16` |
| `28..32` | zero[4] | Reserved zero |
| `32..48` | `roads_domain_hash` | Provider domain hash |
| `48..64` | `member_domain_hash` | Member domain hash |
| `64..80` | `gateway_node_id` | Gateway node ID |
| `80..96` | `res_class` | Zero-padded UTF-8, no interior NUL |
| `96..112` | `res_instance` | Zero-padded UTF-8 |
| `112..176` | `dial_endpoint` | Zero-padded UTF-8 |
| `176..192` | `tags` | Zero-padded UTF-8 |

Verification enforces exact total length, exact magic, zero reserved bytes, signature under the expected `roads` CA public key, `expected_roads_hash`, canonical group-set framing under `GROUP_LIMITS`, and strict UTF-8/padding rules. The old service-record and FROST package tags are rejected rather than converted.

**Current boundary:** the signed service record and single-operator signing round trip are implemented and host-tested, including canonical required-group sets. `AuthoritySigner::sign_service_record` refuses threshold mode with `QuorumRequired`, and `RoadsVfs` exposes only the claim/pop/crl/status/issue_pairwise/frost namespace, not a `/n/dom/<roads>/services/` projection. Cross-domain union-mount discovery, soft-mount degradation, and threshold-signed service publication therefore remain integration work rather than live service-directory evidence.

The `roadssrv` binary is a provisioning CLI with `ca-pub` and `sign-crl`; the richer authority namespace is a library VFS. Do not infer a running production authority daemon from these library types.

## Revocation and defederation

Three distinct scopes cut off access without revoking unrelated users or requiring pooled transport teardown:

| Scope | Artifact and authority | Live check |
|---|---|---|
| Global user revocation | Provider canonical `R9CRL\0\0\0` image, signed by the `roads` operator or FROST quorum | New ingress and existing provider/serial/UID capability checks fail |
| Single-user domain ban | Local canonical `<roads>.deny.roar` denial set controlled by the local domain | Same checks fail only in that domain; other domains still trust the credential |
| Full provider defederation | Local signed `R9RBAC\0\0` policy with provider `enabled = false` and a new full-width `policy_seq`, matched by `r9-roads::TrustedProvider.enabled = false` | Provider-disabled new ingress and empty-permission re-evaluation on existing sessions |

The canonical CRL envelope is `R9CRL\0\0\0`:

- 176-byte header; signed prefix `0..112` under `r9 mesh crl\0`; 64-byte Ed25519 signature at `112..176`.
- `0..8` magic `R9CRL\0\0\0`; `8..12` total length `u32`; `12..14` issuer KID; `14..16` reserved zero; `16..32` domain hash; `32..48` issuer ID; `48..56` `crl_seq: u64` (nonzero); `56..58` `min_valid_epoch`; `58..60` `current_epoch` (nonzero, at least floor); `60..64` issuer count (at most 4096); `64..68` UID frame length; `68..80` reserved zero[12]; `80..112` BLAKE3 body digest.
- Body: one canonical `R9IDSET\0` full-width UID frame (may be empty but must be present) followed by issuer-sorted `(issuer_id[16] || nonempty canonical R9IDSET\0 serial-reference frame)` entries. Maximum length is 16,842,928 bytes; sets share the aggregate `GROUP_LIMITS` budget. Decoding rejects old magics/version bytes/labels, nonzero reserved bytes, rollback of `crl_seq` or `min_valid_epoch`, stale sequences, malformed frames, and trailing bytes.

`verify_crl_mirror` verifies signature, root/provider domain/issuer, sequence floor, and freshness. Canonical CRL freshness allows at most 2 epochs (epoch = 1 day) of age and 1 epoch of future clock skew; a mirror older than `max_crl_staleness_sec` is additionally refused with `CrlStale` when the provider has `crl_fail_closed = true` (default `max_crl_staleness_sec = 300`). `CrlMirror::check_cert_epoch` rejects a certificate whose `valid_from` predates the CRL's emergency `min_valid_epoch`. Mirrors reject stale or rollback sequences and malformed bodies.

For active capabilities, `check_active_cap_token` checks provider enablement, nonzero serial, optional full-width UID, upstream revocation, and local denial using exact domain/issuer-qualified `CertificateRef` and UID sets. Master revocation can include all vaulted pairwise serials. These are identity checks, not RBAC role edits; `crl_seq` and `policy_seq` are independent. See the [CRL propagation](rbac-and-quotas.md#crl-propagation-is-not-an-rbac-policy-update) and [defederation](rbac-and-quotas.md#defederation-sequence) sequences.

Current code represents provider state in both `r9-rbac::ProviderRecord` and `r9-roads::TrustedProvider`. Each has an independent `enabled` field in the library; deployment wiring must update them coherently when defederating. `domctl rbac provider-disable` changes the signed policy record, not the upstream CRL.

## Evidence and live boundaries

| Area | Current host coverage | Live/evidence boundary |
|---|---|---|
| Flat `R9MC`/`R9CRED\0\0` leaves and tiers | `r9-roads` unit tests and `roadssrv_gates.rs` cover canonical credential round trips, old-format rejection, issuer/role/key/epoch checks, gateway/user separation, and CRL freshness/sequence refusal | No public multi-domain gateway deployment is claimed |
| FROST | `frost.rs` and `roadssrv` tests cover 2-of-3 and 3-of-5 certificate/CRL ceremonies verifying as standard Ed25519, plus forged/replayed/short-quorum failures | All ceremonies are in-process host evidence, not a distributed operator venue |
| Activation proof and pairwise | `pop_registry.rs`, `roadssrv_gates.rs`, and `vfs.rs` tests cover ticket burn, activation, expiry, master-wide revocation, and pairwise issuance | Pairwise execution is host-tested, but ordinary `verify_federated_cert` rejects pairwise `Node` credentials with `MissingUserRole`; no production pairwise ingress is claimed |
| Federation and revocation | `r9-roads`, `roadssrv`, and `tools/perm-suites` host suites cover explicit full-width mapping, projection/claim ceilings, guest attenuation, CRL mirroring, and FROST-signed CRL denial on ingress and active capability | No canonical `roadssrv` QEMU, minimega, or physical federation/defederation run has been recorded after the canonical cutover |
| Service records | Single-operator signed `R9RSVC\0\0` record round trip, canonical group-set framing, and tamper/old-tag rejection | Threshold service-record signing and a live categorical service directory are not implemented |
| Other live evidence | Pre-cutover telemetry ledger entries describe earlier discovery/roaming/CRL pruning runs | That history is not evidence for canonical Roads wire formats, full-width projections, or a full `roadssrv` federation, FROST, or defederation gate |

Reproduction commands:

```sh
cargo test --manifest-path sys/src/lib/r9-roads/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/roadssrv/Cargo.toml
cargo test --manifest-path tools/perm-suites/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
```
