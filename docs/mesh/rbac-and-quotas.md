# RBAC and quota policies

> **Status:** Current implementation; verification boundaries noted below. The quota-bearing v2 format is implemented, but the verification ledger still records formal owner sign-off as pending.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The `R9-RBAC-01` authorization model, the quota-bearing `R9RBAC02`/`R9QE0001` envelope, publication, live demotion, and revocation. This is not the separate membership-only `R9RBAC02` profile in `r9-rbac/src/membership/`.

RBAC separates **who a session is** from **what a domain currently permits**. A `MeshCert`, Noise handshake, and capability token authenticate the session; a signed domain policy determines roles, path permissions, provider ceilings, and quantitative quotas. Routine role or ACL changes therefore do not require certificate reissuance or CRL entries.

Primary implementation and contracts:

- [`r9-rbac`](../../sys/src/lib/r9-rbac/src/lib.rs): signed policy codec, evaluator, handle/lease/stateless fencing primitives.
- [`quota.rs`](../../sys/src/lib/r9-rbac/src/quota.rs): v2 quota records, lattice, and canonical quantity parser.
- [`domctl rbac`](../../sys/src/libstd_r9/examples/domctl/src/rbac_cmd.rs): lossless mutation, compile, sign, self-check, and publish.
- [`exportfs`](../../port/src/exportfs.rs) and [`quota_enforcer`](../../port/src/quota_enforcer.rs): live policy and quantitative enforcement.
- [RBAC specification](../r9-rbac-stacked-acl-spec.md), [frozen quota contract](../mesh-telemetry/decisions/policy.md), and [verification ledger](../mesh-telemetry/VERIFICATION.md).

## Permission and scope model

`PermMask` is a 16-bit mask. Bits 13–15 are reserved and rejected.

| Bit | Permission | Principal operation governed |
|---:|---|---|
| 0 | `WALK` | Traverse a scope without leaking unauthorized QIDs or directory metadata. |
| 1 | `READ` | Read opens, payload reads, and directory reads. |
| 2 | `WRITE` | Write opens and mutation. |
| 3 | `APPEND` | Append-only writes. |
| 4 | `CREATE` | Create files or directories. |
| 5 | `REMOVE` | Unlink entries. |
| 6 | `STAT` | Inspect metadata. |
| 7 | `WSTAT` | Change metadata, rename, or truncate. |
| 8 | `EXEC` | Execute binaries or submit controlled compute work. |
| 9 | `LEASE_READ` | Hold a shared-read `QTLEASED` cache contract. |
| 10 | `LEASE_WRITE` | Hold an exclusive-write lease. |
| 11 | `STREAM` | Allocate bulk stream credit. |
| 12 | `DELEGATE` | Delegate administration; on `/net/mesh/stats`, also explicitly grants aggregate audit visibility. |

A `ScopeId` identifies a canonical filesystem prefix or `svc://` service scope. Walking into a more specific scope selects it; otherwise the child inherits its parent scope. Scope modes are:

- `LegacyGroups64`: use classic owner/group/other mode checks with the projected 64-bit group mask.
- `ExplicitAcl`: the evaluated RBAC mask is authoritative.
- `IntersectPosix9P`: intersect explicit RBAC with classic mode permission checks.

### Roles, inheritance, and narrowing

Roles have dense `u16` IDs and form a DAG through `includes`. The compiler rejects unknown parents and cycles, then folds the graph before runtime. For each role and scope:

- `grant` adds permissions.
- `narrow` removes inherited permissions along that role lineage.
- `guardrailDeny` adds a restriction that is unioned across every active role.
- `replaceParentScope = true` starts path permissions from empty instead of inheriting the parent path's allow mask; inherited guardrail denies still survive.

Conceptually, the compiled role rule is:

```text
allow = ((union(parent role allows) | inherited path allow) - narrow) | grant
guard = union(parent role guards) | inherited path guard | guardrailDeny
```

Memberships, provider default roles, claim-mapped roles, and direct role additions/removals are also closed and folded at compile time. Runtime evaluation walks no role DAG and performs no recursive inheritance computation.

### Overrides, guardrails, and ceilings

For principal `u` at scope `s`, current permission evaluation is:

```text
role_net = union(active role allows) - union(active role guards)
effective = ((role_net | user_allow) - user_deny) & provider_perm_ceiling
```

The consequences are precise:

1. Role grants union; role guardrails subtract from those grants.
2. A direct `UserAllow` can restore a bit removed by a role guardrail.
3. A direct `UserDeny` wins over both role grants and `UserAllow`.
4. The provider permission ceiling is the final intersection, so no role or direct allow can exceed it.
5. A disabled provider resolves to an empty permission ceiling. Anonymous sessions instead use the header's anonymous ceiling and the synthetic anonymous role.

Provider `allowed_groups64_ceiling` separately bounds projected legacy group bits and filters external claims. External claims are inputs to local claim-to-role mappings, not local permissions by themselves. The same ceiling principle applies to a delegated sub-authority: its delegated bitmask is an outer bound, not another role grant. Federated UIDs are partitioned above `0x8000_0000`; native UIDs remain below it, and `0xFFFF_FFFF` remains anonymous. See [Roads federated identity](roads.md).

## Signed policy formats: v1 versus quota-bearing v2

Both formats use a 160-byte little-endian signed header, BLAKE3 body digest `"r9 rbac body v1"`, and Ed25519 signature domain `"r9 rbac hdr sig"` over header bytes `0..96`. Decoders verify the expected domain hash, authority key, signature, body digest, exact table bounds/order, and the caller's full-`u64` minimum accepted policy sequence.

| Property | `R9RBAC01` | `R9RBAC02` |
|---|---|---|
| Magic / version | `R9RBAC01` / 1 | `R9RBAC02` / 2 |
| Base sections | Provider 0, ClaimMap 1, Scope 2, ScopeRoleMatrix 3, Principal 4, IndexArena 5 | Same base sections and record widths |
| Quota data | None on wire | `R9QE0001` extension header, profiles, and bindings |
| Runtime compatibility | Remains decodable unchanged | Accepted by `decode_and_verify_v2`; the v1-only decoder rejects it |
| Export quota admission | No v1 quantitative export enforcement | Enabled for verified identities and anonymous sessions |

The v2 body order is:

```text
160-byte SignedRbacHeader
Section 0 ProviderTable       48-byte records
Section 1 ClaimMapTable       16-byte records
Section 2 ScopeTrieTable      24-byte records
Section 3 ScopeRoleMatrix      8-byte records
Section 4 PrincipalTable      24-byte records
32-byte R9QE0001 extension header
Section 6 QuotaProfileTable   24-byte records
Section 7 QuotaBindingTable   16-byte records
Section 5 IndexArena          remaining signed bytes
```

**Section key `0x05` is already the IndexArena.** It is not a quota section. The older design excerpt that placed quota profiles at `0x05` is superseded. The extension header carries magic, profile/binding counts and byte lengths, and eight zero reserved bytes. Truncation, trailing bytes, count/size mismatches, unsorted or duplicate records, invalid references, and nonzero reserved fields fail closed.

A v1 image has no custom quota bindings. The compatibility `QuotaPolicy` contains only the two canonical profiles below; ordinary v1 evaluation is unlimited, while the quota-aware anonymous evaluator still applies the anonymous ceiling. Actual `exportfs` byte/IOPS/FID admission is a v2 path.

## Quota profiles and the five-stage lattice

Each 24-byte profile contains:

| Field | Width | Meaning |
|---|---:|---|
| `sustained_bps` | `u64` | Sustained data-byte rate; zero denies data I/O. |
| `burst_bytes` | `u32` | Burst allowance; zero denies data I/O. |
| `max_iops` | `u32` | Metadata operation rate; zero denies metadata I/O. |
| `max_stateful_fids` | `u16` | Concurrent stateful FIDs; zero forces stateless access. |
| `qos_class` | `u8` | 0 Critical, 1 MemberInteractive, 2 FederatedStandard, 3 ScavengerAnon. |
| `flags` | `u8` | `ELASTIC_BORROW=0x01`, `HARD_REJECT=0x02`, `DENY_BULK_ON_CONGESTION=0x04`; other bits are invalid. |

Profile IDs 0 and 1 are mandatory and cannot be redefined:

- **0 — unlimited:** all rate/count fields at their maxima, QoS 0, no flags. Only this canonical profile uses max values as the unlimited sentinel. Stream credit advertised on the wire is still clamped to `(1 << 30) - 1`.
- **1 — default anonymous:** 2,097,152 B/s, 262,144-byte burst, 120 IOPS, zero stateful FIDs, QoS 3, and `DENY_BULK_ON_CONGESTION`.

User profiles occupy IDs `2..=0xFFFE`; `0xFFFF` is invalid. Structurally equal profiles are deterministically interned. A composed effective profile need not equal an interned profile: in that case `quota_id` is `INVALID`, but the full composed `QuotaProfile` remains authoritative.

Six binding kinds are available: `RoleDefault`, `ProviderCeiling`, `ScopeGuardrail`, `PrincipalOverride`, `RoleScopeQuota`, and `ScopeDefault`. Scope `0xFFFF` is the wildcard where permitted. Evaluation proceeds through five stages:

1. Start each active role at its default, meet matching role/scope quotas along the scope ancestry, then **join** quotas across roles.
2. Apply an exact `ScopeDefault` as the base when no role quota exists, otherwise meet it into the role-derived quota.
3. Apply an exact or wildcard `PrincipalOverride`. It replaces the role/scope-derived quota from stages 1–2, but not the outer ceilings.
4. Meet every ancestor `ScopeGuardrail` in the current post-override pass, then the provider ceiling, and finally the default anonymous profile for a real anonymous principal.
5. Evaluate the unchanged permission allow/deny rules alongside the resulting quota.

The lattice operations are component-wise:

- **Join** for role union: maximum rates/burst/IOPS/FIDs, minimum QoS class, flags OR.
- **Meet** for narrowing: minimum rates/burst/IOPS/FIDs, maximum QoS class, `ELASTIC_BORROW` AND, and strict flags OR.

Thus a principal override cannot escape scope guardrails, provider ceilings, or the anonymous ceiling.

### Debt survives policy and binding changes

A quota ID, path, binding, or policy-generation change does **not** reset a principal's meter. `PrincipalMeterTable` keys debt by verified owner identity, not by quota ID. Anonymous traffic has bounded fairness children under one aggregate parent, so children cannot multiply the parent allowance.

An actual rate change calls `rebase_debt`, which rescales outstanding time debt rather than forgiving it:

- finite old/new rates: `new_debt = ceil(old_debt * old_rate / new_rate)`;
- a transition to or from unlimited clamps outstanding time debt to the present, as specified by the frozen contract;
- a zero old or new rate leaves the TAT unchanged;
- idle slot reclamation requires elapsed debt and zero open FIDs.

Reservations have exact-once commit/cancel ownership. Successful dispatch commits; failed precharge, short-read reconciliation, `Tflush`, teardown, rekey, policy demotion, and deadline expiry roll back the appropriate charge. Dropping a reservation without commit/cancel deliberately leaves debt charged. Control operations such as clunk, flush, rekey, and lease control remain exempt and can progress while data meters are saturated.

## Compile, sign, and publish

`domctl rbac compile` and `domctl rbac apply` are aliases for one compile/sign/self-check/publish operation; there are no separate sign and publish verbs. Mutation commands first perform a comment/format-preserving `rnix`/Rowan CST edit and then follow the same path.

```sh
# Compile the declarative source, sign the next policy generation, and publish it.
domctl rbac compile \
  --dom lab.r9 \
  --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy \
  --key /adm/keys/da.sign

# Inspect the winning permission and quota derivation without publishing.
domctl rbac explain \
  --principal litho-jv.roads:4011 \
  --scope svc://gpu:compute \
  --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy \
  --key /adm/keys/da.sign

# Examples of mutations that also compile, sign, and publish.
domctl rbac member-drop --role silicon_eng --principal litho-jv.roads:4011 \
  --nix /cfg/r9/rbac.nix --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign
domctl rbac role-guard-deny --role legal_freeze_hold \
  --scope /n/fossil/jv-tapeout --perms write,create,wstat \
  --nix /cfg/r9/rbac.nix --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign
domctl rbac set-quota-profile partnerStandard \
  --bps 8M --burst 256K --iops 200 --fids 32 --qos federated \
  --nix /cfg/r9/rbac.nix --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign
domctl rbac provider-ceiling litho-jv.roads --quota partnerStandard \
  --nix /cfg/r9/rbac.nix --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign
```

The signing key file contains a 32-byte seed encoded as 64 hex characters. Do not put its contents in commands, logs, or documentation. Quantities accept unsigned decimal plus optional `K`, `M`, `G`, `T`, `KiB`, `MiB`, `GiB`, or `TiB`; these are binary multipliers and overflow-checked.

Publication currently does the following:

1. Read and verify the previous policy, if present.
2. Compile against that snapshot, preserving/incrementing affected stateless epochs and choosing the next full-`u64` sequence with saturating addition.
3. Emit v1 for the default compatibility quota table, otherwise v2.
4. Sign and immediately decode/verify the new image as a self-check.
5. Write the edited Nix, if any, through `.tmp` + rename, then write the signed policy through its own `.tmp` + rename.

Each file replacement is atomic; the pair is not one distributed transaction. Publishing these local artifacts also does not by itself prove that every server has reloaded them. Distribution uses the `QTLEASED` policy contract or an explicit live load. The mesh device accepts:

```text
rbac <policy-path> <32-byte-trust-public-key-hex>
rbac-hex <hex-policy-path> <32-byte-trust-public-key-hex>
```

The live loader accepts at most 1 MiB, verifies the signed image against the current sequence floor, installs it for stats, and attaches it to peer export sessions. The trust key here is the public verification key, not the signing seed.

### Policy update sequence

This is the current compile/publish and reload model. `QTLEASED` is the frozen distribution contract; the recorded aarch64 QEMU gate used the explicit `#m/ctl` reload path.

```mermaid
sequenceDiagram
    actor A as Administrator
    participant D as domctl rbac
    participant P as Domain policy store
    participant S as Export server
    participant C as Client
    A->>D: Mutation or compile/apply
    D->>P: Read and verify previous image
    D->>D: Fold roles, scopes, quotas, advance u64 seq, sign and self-check
    D->>P: Atomic rename edited Nix, if changed
    D->>P: Atomic rename signed policy
    alt QTLEASED distribution
        P-->>S: Invalidate leased policy snapshot
    else Explicit live load
        A->>S: rbac or rbac-hex plus trust public key
    end
    S->>S: Verify domain, signature, body, tables, and sequence floor
    S-->>C: Subsequent operations use the new generation
    Note over D,S: Local publication and server activation are separate evidence points
```

## Live demotion: handles, leases, and stateless epochs

The authoritative generation is `u64` in the decoded header, resolved principal context, `HandlePermit`, export `FidMeta`/`FidAction`, lease metadata, caches, and invalidation. The wire `StatefulHandle` remains eight bytes; scope, quota, and generation stay server-side. No low-32-bit comparison is valid, including across `u32::MAX` and `2^32`.

- **Open handles:** a same-generation validated FID takes the fast path. After a policy change, its next operation re-evaluates the required permissions and quota. A permitted handle is rebound to the new generation; a demoted operation returns permission denied without requiring a Noise reconnect or sacrificing unrelated users on a pooled channel.
- **Deferred operations:** a policy-generation mismatch cancels the reservation and returns an error instead of dispatching stale work.
- **Read/write leases:** shared-read requires `READ | LEASE_READ`; exclusive-write requires `WRITE | LEASE_WRITE`. `lease_clients_to_revoke` identifies only holders that lost those bits, allowing targeted `Tlease_revoke` and generation fencing rather than a connection storm.
- **Stateless immutable capabilities:** there is no per-FID server slot to recheck. The compiler compares old/new read permission and increments `stateless_epoch` only for a narrowed scope and its descendants. `stateless_cap_epoch_current` then rejects old-epoch 36-byte capabilities while unrelated scopes retain their epochs.
- **R9MS:** its v1 `policy_seq` field is only `u32`; encoding above `u32::MAX` returns `PolicySeqOverflow`. The 144-byte coherent feedback record carries the full `u64` generation.

The lease-audit and stateless-epoch functions are host-tested primitives. The aarch64 live gate proves a signed seq-1→seq-2 reload on one held sealed session, not every lease/stateless demotion scenario.

### Quota admission and live rebase sequence

The quota path below is implemented and host-tested. Live QEMU evidence covers policy reload and filtering; throttled shaping under load remains a separate pending gate.

```mermaid
sequenceDiagram
    participant C as Client
    participant E as Export session
    participant P as Active policy
    participant M as Principal meters
    C->>E: Operation with verified capability identity
    E->>P: Evaluate effective permission and quota
    P-->>E: PermMask plus composed QuotaProfile
    E->>M: Charge before allocation or dispatch
    alt Reject
        M-->>E: Zero credit, oversize, FID limit, or congestion denial
        E-->>C: Rerror without uncommitted debt
    else Pace
        M-->>E: Reservation and bounded wait
        E->>E: Queue at most 64 deferred requests
        E-->>C: Dispatch once, or cancel on flush, deadline, teardown, or policy change
    else Allow
        M-->>E: Reservation
        E-->>C: Dispatch and commit actual charge
    end
    E->>P: Install newer signed generation
    E->>M: Re-evaluate same owner and rebase only changed rates
    Note over P,M: Quota ID, path, or policy changes alone never reset debt
```

## CRL propagation is not an RBAC policy update

CRLs and RBAC policies have different authorities, sequence spaces, and purposes.

| Concern | Provider/local CRL | Signed RBAC policy |
|---|---|---|
| Artifact | `revoked.roar` or per-provider `.deny.roar` | `rbac.policy` |
| Sequence | `crl_seq: u64` | `policy_seq: u64` |
| Meaning | A certificate serial or principal UID is revoked/banned | Roles, scopes, ceilings, provider enablement, and quotas changed |
| Typical authority | `roads` operator/quorum, or local admin for `.deny.roar` | Local Domain Authority |
| Routine role edit required? | No | Yes |
| Certificate/key compromise response | Yes, revoke identity artifacts | Not sufficient by itself |
| Live check | Provider/serial/UID against upstream and local deny sets | Re-resolve principal and re-fence handles/leases/epochs |

A master `roads` revocation can include the master UID, master serial, and every vaulted pairwise serial. A local deny affects only that domain. Neither requires recompiling unrelated role definitions.

### CRL propagation sequence

The signature, monotonic sequence, Roaring body, and active-capability checks are current host-tested behavior. `QTLEASED` mirror invalidation is the distribution contract; no fleet-wide propagation claim is made.

```mermaid
sequenceDiagram
    participant O as roads operator or quorum
    participant R as roads authority
    participant M as Domain CRL mirror
    participant E as Export server
    participant C as Client
    O->>R: Revoke serial or UID and vaulted pairwise serials
    R->>R: Stage next crl_seq and serial/UID Roaring body
    O->>R: Single Ed25519 or FROST k-of-n signature
    R-->>M: Publish revoked.roar through leased mirror update
    M->>M: Verify domain, signature, body, sequence, and staleness policy
    C->>E: Request using an existing capability token
    E->>M: Check provider serial and UID plus local deny set
    alt Revoked or banned
        M-->>E: Match
        E-->>C: Permission denied, unrelated sessions remain usable
    else Not revoked
        M-->>E: No match
        E->>E: Continue with current RBAC evaluation
    end
    Note over R,E: crl_seq is independent of RBAC policy_seq
```

### Defederation sequence

Defederation is local policy, not an upstream CRL update. Current code has provider enable state in both `r9-rbac::ProviderRecord` and `r9-roads::TrustedProvider`; deployment wiring must keep those views coherent. Both disabled paths fail closed.

```mermaid
sequenceDiagram
    actor A as Local domain administrator
    participant D as domctl rbac
    participant P as Signed local policy
    participant S as Domain verifier and export server
    participant C as Federated client
    A->>D: provider-disable for one roads provider
    D->>P: Set enabled false, advance policy_seq, sign and publish
    P-->>S: Reload and verify the new local generation
    S->>S: Resolve disabled provider with empty permission ceiling
    C->>S: New handshake or next operation on an existing capability
    S-->>C: ProviderDisabled or permission denied
    Note over A,S: No upstream CRL edit, certificate reissue, or required pooled-socket teardown
    Note over S: Other providers and local principals are evaluated independently
```

## Verification and remaining work

| Area | Current implementation | Host evidence | QEMU / fleet / physical boundary |
|---|---|---|---|
| v1/v2 codec, DAG, lattice, compiler | Signed decode/encode, Sections 6/7, CST mutation, `explain` | Local run: `r9-rbac` 13 + 7 membership + 7 quota tests passed. Ledger: domctl gates and real Nix parity 120 positive / 338 negative. | No cross-architecture wire incompatibility is claimed; formal v2 owner sign-off remains pending. |
| Open-handle and quota enforcement | Full-`u64` FIDs, bounded GCRA tables, deferred pacing, rollback, replacement stream credit | Ledger: `exportfs_rbac_reclaim`, `quota_enforcer`, and related port suites; local permission harness: 14/14 passed. | aarch64 HVF passed twice for owner/auditor/denied filtering and seq 1→2 on one held session. Throttled three-persona shaping and authenticated-drop behavior are not QEMU-proven. |
| Leases and stateless epochs | Targeted lease-selection and scoped epoch primitives | domctl gate pins and permission lease suites. | No live QEMU proof of every policy-driven lease purge or immutable-epoch revocation. |
| CRL and defederation | Provider/serial/UID verification, active-capability checks, provider disable | Local `roadssrv` run: 28/28 passed; federation suite 3/3 within the 14-test permission harness. | No full `roadssrv` federation/defederation minimega or physical run. General aarch64 discovery CRL revocation is not that evidence. |
| Remaining venues | Native x86_64 and aarch64 implementations exist | Repeated host evidence is recorded in the ledger. | x86_64 QEMU needs an x86_64-linux venue; minimega and physical evidence are absent. |

Useful reproduction commands:

```sh
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/roadssrv/Cargo.toml
cargo test --manifest-path tools/perm-suites/Cargo.toml
nix run .#mesh-telemetry-host
nix run .#boot-r9-mesh-telemetry-a64
# Requires an x86_64-linux venue:
nix run .#boot-r9-mesh-telemetry-x64
```
