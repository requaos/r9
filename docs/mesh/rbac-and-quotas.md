# RBAC and quota policies

> **Status:** Host-tested implementation of the 06-19 `domstate` seam and 06-20 serving-node quota/congestion integration, plus a live aarch64 six-guest two-serving-node quota gate (three domstate replicas, serving nodes A/B, witness) green twice under HVF; the x86_64 KVM quota gate is prepared for owner handoff and not yet run. Verification boundaries and host-versus-live distinctions are noted below.
> **Verified against:** 2026-12-31 06-20 host suites (`domain_quota`, `quota_live`, quota/exportfs pins, `test-9p`, `test`, `test-user`, check/clippy, both kernel builds) twice and live aarch64 HVF six-guest gate twice; quota/lease domain-authority, FID-headroom, crash-liability, anonymous-child, congestion, and outage contracts frozen by the 06-16 contract freeze.
> **Scope:** The unified full-width authorization model, the signed `R9RBAC\0\0` image, directory-bound membership and projections, the quota lattice, the frozen domain allowance contract ([`domstate`](domstate.md)) and the current process-local serving-authority quota and lease-domain registries, exact operation permission mappings, live demotion, successor publication linearization, and the distinction between CRLs and policy updates.

RBAC separates **who a session is** from **what a domain currently permits**. A canonical certificate/credential and Noise session authenticate a principal; a signed domain policy decides roles, path permissions, provider group ceilings, projections, and quantitative quotas. Routine role, group, or quota changes therefore do not require certificate reissuance or CRL entries.

One unversioned policy image, `R9RBAC\0\0`, carries membership, role and scope rules, explicit principals, foreign group projections, directory labels, and quotas in fixed sections. Full-width `u64` UIDs and GIDs, canonical `R9IDSET\0` group sets, and full-width `u64` policy sequences are used throughout the policy, compiler, evaluator, and enforcement paths. Older RBAC formats and quota extensions are rejected rather than decoded or converted.

Primary sources and contracts:

- [`r9-rbac`](../../sys/src/lib/r9-rbac/src/lib.rs), [`wire.rs`](../../sys/src/lib/r9-rbac/src/wire.rs), [`codec.rs`](../../sys/src/lib/r9-rbac/src/codec.rs), and [`quota.rs`](../../sys/src/lib/r9-rbac/src/quota.rs): unified codec, evaluator, membership views, projections, and quota lattice.
- [`domctl rbac`](../../sys/src/libstd_r9/examples/domctl/src/rbac_cmd.rs), [`rbac_compile.rs`](../../sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs), and [`rbac_cst.rs`](../../sys/src/libstd_r9/examples/domctl/src/rbac_cst.rs): Nix extraction, compilation, lossless CST mutation, signing, and publication.
- [`security-mesh.nix`](../../nix/modules/r9/security-mesh.nix), [`programs-users.nix`](../../nix/modules/r9/programs-users.nix), and [`rbac_quota.rs`](../../sys/src/lib/r9-nixcfg/src/rbac_quota.rs): Nix schema, decimal-string IDs, and `mesh.rbac` validation.
- [`exportfs`](../../port/src/exportfs.rs), [`quota_enforcer.rs`](../../port/src/quota_enforcer.rs), [`fossil` RBAC](../../fossil/src/rbac.rs), [`fossilsrv` policy](../../sys/src/libstd_r9/examples/fossilsrv/src/policy.rs), [`upas`](../../sys/src/libstd_r9/examples/upas/src/mailfs.rs), [`chat-rs`](../../sys/src/libstd_r9/examples/chat-rs/src/srv.rs), [`meshviz`](../../sys/src/libstd_r9/examples/meshviz/src/wire.rs), and [`r9-infer`](../../sys/src/libstd_r9/examples/r9-infer/src/guardrail.rs): policy consumers.
- [`domstate`](domstate.md) and the frozen 06-16 allowance/session records: replicated domain-state service contract, `R9DSLES\0` allowance leases, `R9DSSES\0` logical sessions, Raft records, and the named verification matrix. The 06-19 state-machine/client seam, the 06-20 serving-node `DomainQuotaClient` allowance/FID/anonymous/congestion integration, and the live six-guest two-serving-node quota gate (aarch64 HVF green twice; x86_64 KVM green twice on the recorded venue) are implemented; the live venue and host-vs-live transport boundary are recorded below.
- [Unified RBAC design contract](../../.planning/wp0/rbac.md), [Roads federation](roads.md), and [telemetry and meshviz](telemetry-and-meshviz.md).

## Permission and scope model

`PermMask` is a 16-bit mask. Bits `0..=12` are defined; bits `13..=15` are reserved and rejected everywhere.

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

A scope record identifies a canonical filesystem prefix or `svc://` service scope. Scope IDs are dense `u16` values from `0` through `scope_count - 1`; scope `0` is `/` with parent `0`, and every other scope has a lower-numbered parent so the table is already in parent-before-child order. Paths are normalized, globally unique, and nonempty. Walking into a more specific canonical child selects that child; otherwise the child inherits its parent scope, and `/..` follows the parent scope. Fossil requires `WALK` at every scope along a path and the requested mask at the longest matching target scope.

Scope modes are byte values `0`, `1`, and `2`:

- `PosixGroupSet` (`0`): classic owner/group/other checks with full-width UID/GID and effective serving `IdSet64` membership; there is no 64-bit group mask.
- `ExplicitAcl` (`1`): the evaluated RBAC mask is authoritative.
- `IntersectPosix9P` (`2`): intersect explicit RBAC with the classic mode result.

All three remain subject to the provider permission ceiling.

### Exact operation permission mappings

Certified export and mount operations evaluate the canonical unified RBAC mask against the full-width origin and mapped identity, effective serving groups, active policy generation, and FID owner. The required mappings are explicit and fail closed before any backend effect:

| Operation | Unified RBAC requirement |
|---|---|
| Walk/traverse | `WALK` on every traversed scope. |
| Read open/read | `READ`. |
| Execute open | `EXEC` only; no additional `READ` requirement is added. |
| `Tstat` | `STAT`, not `READ`. |
| Open/write/truncate/append | `WRITE`; `OTRUNC` is an effect and lease admission must precede it. |
| Create file or directory | `CREATE` on the parent; subsequent open uses the child scope's required permission. |
| Remove | `REMOVE` on the target and parent as defined by the unified evaluator. |
| `Twstat` | `WSTAT` on the source, plus destination-parent and destination-scope permission for rename; truncate also requires `WRITE`. |
| Shared-read lease | `READ` + `LEASE_READ`. |
| Exclusive-write lease | `WRITE` + `LEASE_WRITE`. |
| Read stream | `READ` + `STREAM`. |
| Write stream | `WRITE` + `STREAM`. |
| Sync/fenced sync | `WRITE`; a write-lease-fenced sync additionally requires a valid current `LEASE_WRITE` generation. |

Certified identity and the current receipt/publication/CRL binding are rechecked before every protected operation, including special paths such as `Tsync` and stream operations; `Authority::permits` alone is not a substitute for RBAC evaluation. Changing a file's owner or mode does not change the authenticated principal, policy binding, or meter owner, and legacy user/group strings are never translated into mask authority.

### Roles, inheritance, and narrowing

Roles have dense `u16` IDs in `0..=0xFFFE` and form a DAG through `includes`. The compiler rejects unknown parents and cycles, performs a topological closure, and folds the result into precomputed `(scope, role)` rules plus closed principal, provider-default, and claim role lists. Runtime evaluation walks no role DAG and performs no recursive inheritance.

For each role and source scope:

- `grant` adds permissions.
- `narrow` removes inherited permissions along that role and path lineage.
- `guardrailDeny` adds a restriction that is unioned across every active role.
- `replaceParentScope = true` starts inherited path permissions from empty while retaining inherited path guardrails.

The compiled rule is:

```text
allow = ((union(parent role allows) | inherited path allow) - narrow) | grant
guard = union(parent role guards) | inherited path guard | guardrailDeny
```

A scope record's path hash is `Keyed_BLAKE3(key = domain_hash[16] || "r9 rbac scope\0\0\0", msg = "r9 scope tpht" || canon_path)[0..8]`, stored little-endian. The key is 32 bytes: the 16-byte domain hash followed by the 16-byte NUL-padded label.

### Overrides, guardrails, and ceilings

For a resolved principal context at scope `s`, permission evaluation is:

```text
role_net = union(active role allows) - union(active role guards)
effective = ((role_net | user_allow) - user_deny) & provider_perm_ceiling
```

The consequences are precise:

1. Role grants union; role guardrails subtract from those grants.
2. A direct user allow can restore a bit removed by a role guardrail.
3. A direct user deny wins over role grants and direct allows.
4. The provider permission ceiling is the final intersection; no role or direct allow can exceed it.
5. A disabled provider resolves to an empty permission ceiling and contributes no default or claim roles.
6. Anonymous evaluation uses the header's explicit anonymous ceiling and optional explicit anonymous role only; an absent, invalid, or unverified credential is never silently promoted to an anonymous grant.

### Principals, group claims, and projections

A policy principal row is explicit. `Principal` values on the wire use kind `0=Anonymous`, `1=Node`, or `2=User`; only `Principal::User` rows are admitted in the policy PrincipalTable. A node credential receives no user or group grants from user RBAC.

Each principal row carries:

- `provider_slot`: `0` is the local serving domain; nonzero slots are foreign providers.
- `uid`: full-width origin-domain `Uid` (`u64`, nonzero).
- `mapped_uid`: full-width serving-domain `Uid` (`u64`, nonzero); slot `0` requires `mapped_uid == uid`; foreign `mapped_uid` values must be unique and must not collide with local UIDs; every mapped UID needs a serving directory user row.
- `projected_groups`: a `SetRef` to a canonical serving-domain `IdSet64` allowlist. This is a limit, not a grant; an empty set is valid.
- `flags`: `HAS_EXPLICIT_ROLES` (`0x0001`, matches a nonzero role count) and `HAS_DROP_ROLES` (`0x0002`, suppresses provider default roles and claim roles while preserving explicit principal roles).
- Folded explicit role IDs and sorted per-scope `allow`/`deny` overrides.

Provider `group_ceiling` is a `SetRef` to a canonical `IdSet64` allowlist of serving GIDs; an empty set is valid. Claims are 24-byte records `(provider_slot, role_id, gid, required: SetRef)` sorted by `(provider_slot, gid, role_id)`. A claim grants its role only when `gid` is in the caller's effective serving group set and every GID in `required` is also present, and only when the principal does not have `HAS_DROP_ROLES`; `gid` must not occur inside `required`.

Resolution for a verified `Principal::User(origin_domain, uid)` uses its verified credential's granted group set `Gcred` in the origin domain:

1. Find exactly one provider record whose origin domain hash matches; slot `0` is used only when origin equals the serving domain, otherwise the matching foreign slot. Require the provider to be enabled and the origin to be admissible.
2. Find the PrincipalTable row by `(provider_slot, uid)`. A missing row is denied; there is no transient, first-UID, hash-derived, or anonymous fallback.
3. Let `allowed = provider.group_ceiling ∩ principal.projected_groups`.
4. For local slot `0`, effective serving groups are `Gcred ∩ allowed`.
5. For a foreign slot, effective serving groups are `{ serving_gid | projection(slot, origin_gid, serving_gid), origin_gid ∈ Gcred, serving_gid ∈ allowed }`, sorted and deduplicated into a canonical `IdSet64`.
6. Provider defaults and matching claims, then explicit principal roles, determine the active roles; provider permission ceiling and folded rules determine permissions; the quota evaluator determines the effective quota.

The 18-byte ProjectionTable record `(provider_slot, origin_gid, serving_gid)` is foreign-only (slot `0` forbidden), sorted by `(provider_slot, origin_gid)`. One origin GID cannot select multiple targets; two origin GIDs may map to the same serving GID. Without a projection, a foreign GID contributes nothing. Numeric equality between origin and serving GIDs is not an implicit projection. Provider `group_ceiling`, principal `projected_groups`, and projections are all limits or filters; none is an alternate role grant.

### Directory labels and `import`

The verified serving-domain `R9US` directory (`/n/dom/<dom>/users` and its detached signature) is the sole source of user and group names. The policy's signed arena starts with a directory label block (`R9GROUP\0`, described below) that must match the verified directory's sequence, body digest, mapped user labels, and complete sorted group label list exactly. A policy with a stale or mismatched directory is rejected even if its own signature is valid.

Compiler group tokens in Nix/CLI are either canonical unsigned decimal GID strings (including values above `u32::MAX`) or exact labels from `directory.groups()`. The token `import` resolves to the GID of the serving directory group row whose label is `import`; if no such group row exists, compilation fails. A user row named `import` never resolves as a group, and there is no decimal-name fallback, bit shift, or bitset interpretation. Runtime `group_id(domain, name)` uses only embedded signed labels for the policy domain, and `allows_named(domain, name)` / `allows_import(serving_domain)` succeed only when the exact full-width GID is in the effective serving `IdSet64`. No name string grants access by itself.

## Signed policy image: `R9RBAC\0\0`

All integers are unsigned little-endian, with no implicit alignment, padding, terminator, or trailing bytes. The complete image is at most **1,048,576 bytes** (1 MiB). The fixed signed header is **208 bytes** and signed bytes `0..144` carry the Ed25519 signature domain `"r9 rbac hdr sig\0"`; the body digest at `112..144` is `BLAKE3("r9 rbac body\0" || raw[208..])`; bytes `144..208` carry the 64-byte Ed25519 signature.

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | magic | Exact `R9RBAC\0\0` |
| `8..10` | zero[2] | Former version field; all zero required |
| `10..12` | `issuer_kid` | Nonzero signing key ID; must match the trusted root/directory KID |
| `12..16` | `flags` | All zero required |
| `16..24` | `policy_seq` | Full nonzero `u64`; compared full width everywhere; must meet the caller's inclusive sequence floor |
| `24..26` | `issued_epoch` | Epoch at issuance; must not exceed the admission current epoch and must be at least `min_valid_epoch` |
| `26..28` | `min_valid_epoch` | Policy/credential epoch floor |
| `28..30` | `anon_perm_ceiling` | Permission bits only; reserved bits zero |
| `30..32` | `anon_flags` | Bit 0 `ANON_HAS_ROLE`; bits `1..15` zero |
| `32..48` | `domain_hash` | Serving domain; must equal the expected domain and trusted directory domain |
| `48..52` | `provider_count` | Provider table count |
| `52..56` | `claim_count` | Claim table count |
| `56..60` | `scope_count` | Scope table count; IDs dense `0..scope_count-1` |
| `60..64` | `rule_count` | Scope-role rule count |
| `64..68` | `principal_count` | Principal table count |
| `68..72` | `projection_count` | Projection table count |
| `72..76` | `quota_profile_count` | `2..=65535` |
| `76..80` | `quota_binding_count` | Quota binding count |
| `80..84` | `arena_byte_len` | Exact IndexArena length, at most 786,432 |
| `84..86` | `anon_role_id` | Valid role `0..=0xFFFE` iff `ANON_HAS_ROLE`; otherwise `0` |
| `86..88` | zero[2] | All zero required |
| `88..104` | `issuer_id` | Nonzero stable issuer ID; must match trusted root/directory issuer |
| `104..112` | zero[8] | All zero required |
| `112..144` | `body_blake3` | `BLAKE3("r9 rbac body\0" || raw[208..])` |
| `144..208` | `ed25519_sig` | Ed25519 over `"r9 rbac hdr sig\0" || raw[0..144]` |

Admission verifies strict Ed25519, constant-time digest comparison, exact length, all zero/reserved fields, trusted domain/issuer/KID agreement, a verified serving directory and independently pinned root, the sequence floor, epoch bounds, and exact directory-block agreement before allocating tables. A policy signed by a different key, wrong issuer, wrong KID, stale sequence, or mismatched directory is rejected with no lookup or closure fallback.

`ANON_HAS_ROLE=1` reserves `anon_role_id` exclusively for the synthetic anonymous scope-rule role. It must not appear in provider default roles, claims, principal role lists, or quota role bindings. Anonymous evaluation uses that role only if present, plus `anon_perm_ceiling`, plus the mandatory default anonymous quota meet. `ANON_HAS_ROLE=0` means no anonymous scope rules; the anonymous ceiling still applies to the empty allow set.

### Primitive wire types

| Type | Size | Layout |
|---|---:|---|
| `Uid` | 8 | `u64`; valid `1..=u64::MAX`; `0` invalid and never anonymous |
| `Gid` | 8 | `u64`; every value `0..=u64::MAX` is valid, including `0`, `63`, `64`, `2^32+1`, and `u64::MAX` |
| `Domain` | 16 | Opaque domain hash bytes |
| `IssuerId` | 16 | Nonzero 128-bit ID; `[0;16]` invalid; byte-lexicographic ordering |
| `CertificateRef` | 40 | `0..16` domain, `16..32` issuer ID, `32..40` serial `u64` (`1..=u64::MAX`); sort `(domain, issuer_id, serial)` |
| `Principal` | 40 | Kind byte (`0=Anonymous`, `1=Node`, `2=User`), `1..8` zero[7], `8..24` domain[16], `24..40` body. Anonymous body zero; Node body node ID[16]; User body UID `u64` at `24..32` plus zero[8] at `32..40` |
| `SetRef` | 8 | `0..4` arena byte offset `u32`, `4..8` frame length `u32`, absolute from arena byte 0 |
| `PermMask` | 2 | Bits `0..=12`; bits `13..=15` zero |

A `SetRef` length must be nonzero and equal the exact canonical `IdSet64` frame length; its offset must be at least the directory block length and its end must fit inside `arena_byte_len`. The target must be exactly one canonical `R9IDSET\0` frame; an empty set is its 32-byte header, never a missing or zero-length reference. Shared frames are accepted but every reference occurrence is charged again by the decoder.

Canonical text tokens at CLI/Nix/JSON boundaries are uppercase-free unsigned ASCII decimal (1–20 digits, no sign, no leading zero, checked through `18446744073709551615`) or 32 lowercase hex digits for binary IDs. Floats, packed `(slot << 32) | uid` values, high-bit partitions, and hash-derived UIDs are not accepted.

### Body section order and fixed records

The body begins at byte `208`. Counts are exact, sections cannot overlap or be omitted, and trailing bytes are rejected:

```text
S0 = 208
S1 = S0 + 48 * provider_count
S2 = S1 + 24 * claim_count
S3 = S2 + 24 * scope_count
S4 = S3 + 8  * rule_count
S5 = S4 + 40 * principal_count
S6 = S5 + 24 * quota_profile_count
S7 = S6 + 24 * quota_binding_count
ARENA = S7 + 18 * projection_count
EOF = ARENA + arena_byte_len
require EOF == raw.len(), raw.len() <= 1048576, arena_byte_len <= 786432
```

| Section | Bytes | Width | Record |
|---:|---|---:|---|
| 0 | `S0..S1` | 48 | ProviderTable |
| 1 | `S1..S2` | 24 | ClaimTable |
| 2 | `S2..S3` | 24 | ScopeTrieTable |
| 3 | `S3..S4` | 8 | ScopeRoleMatrix |
| 4 | `S4..S5` | 40 | PrincipalTable |
| 5 | `S5..S6` | 24 | QuotaProfileTable |
| 6 | `S6..S7` | 24 | QuotaBindingTable |
| 7 | `S7..ARENA` | 18 | ProjectionTable |
| 8 | `ARENA..EOF` | variable | IndexArena |

**Provider record (48 bytes):** `0..2 provider_slot` strictly ascending with exactly one slot `0`; `2 enabled` (0/1, slot `0` must be 1); `3 crl_fail_closed` (0/1, slot `0` must be 1); `4..20 provider_domain_hash` (slot `0` equals header domain, foreign origins differ from serving domain and are unique); `20..28 group_ceiling: SetRef`; `28..30 allowed_perm_ceiling`; `30..32 default_roles_count`; `32..36 default_roles_offset` (0 iff count is 0, otherwise at least directory block length); `36..40 max_crl_staleness_sec`; `40..48 zero[8]`. Default-role slices contain strictly increasing unique role IDs in `0..=0xFFFE` and exclude the anonymous role.

**Claim record (24 bytes):** `0..2 provider_slot` (must exist), `2..4 role_id`, `4..8 zero[4]`, `8..16 gid`, `16..24 required: SetRef`. Sorted strictly ascending and unique by `(provider_slot, gid, role_id)`.

**Scope record (24 bytes):** `0..8 path_hash64`, `8..10 parent_scope_id`, `10..12 scope_id` (equals record index), `12 scope_mode`, `13 flags` (must be 0), `14..16 stateless_epoch` (nonzero), `16..20 canon_path_offset`, `20..22 canon_path_len` (nonzero UTF-8 bytes, no NUL or trailing slash, normalized), `22..24 zero[2]`. `scope_id == 0` is `/` with parent `0`; parents always precede children.

**Rule record (8 bytes):** `0..2 scope_id`, `2..4 role_id`, `4..6 allow: PermMask`, `6..8 guard_deny: PermMask`. Sorted strictly ascending and unique by `(scope_id, role_id)`; a non-anonymous rule cannot use the anonymous role, and `0xFFFF` is never valid.

**Principal record (40 bytes):** `0..2 provider_slot` (must exist; slot `0` local), `2..4 flags`, `4..12 uid`, `12..20 mapped_uid`, `20..28 projected_groups: SetRef`, `28..32 roles_byte_offset`, `32..36 role_count` (at most 65535), `36..40 override_count` (at most `scope_count`). Sorted strictly ascending and unique by `(provider_slot, uid)`. If role and override counts are both zero, `roles_byte_offset` must be 0; otherwise the arena slice begins with `role_count` strictly increasing `u16` role IDs followed by `override_count` 8-byte overrides sorted by scope: `scope_id:u16`, `allow:u16`, `deny:u16`, `zero[2]`.

**Quota profile record (24 bytes):** described below. **Quota binding record (24 bytes):** described below. **Projection record (18 bytes):** `0..2 provider_slot` (nonzero existing foreign provider), `2..10 origin_gid`, `10..18 serving_gid`, sorted by `(provider_slot, origin_gid)`.

### IndexArena and directory label block

IndexArena starts at `ARENA`. Its first object is the signed directory label block; every other referenced object starts at or after the block's end. Offsets are absolute from arena byte 0. No padding is inserted.

| Bytes from arena start | Field | Rule |
|---|---|---|
| `0..8` | magic | Exact `R9GROUP\0` |
| `8..12` | `group_label_count` | Must equal verified directory `groups().len()` |
| `12..16` | `user_label_count` | Must equal header `principal_count` |
| `16..24` | `directory_sequence` | Nonzero; must equal verified directory sequence |
| `24..56` | `directory_digest` | Must equal verified directory body digest |
| `56..` | user labels | `user_label_count` entries in PrincipalTable row order: `len:u8` (`1..=27`) + valid Plan 9 name bytes, equal to the verified directory name for each `mapped_uid` |
| next | group labels | `group_label_count` entries in strictly increasing GID order: `gid:u64` + `len:u8` + name bytes, exactly equal to verified `directory.groups()` order and names |

User and group names are copied signed names, not membership authority. A missing, extra, reordered, or mismatched label rejects the policy. The block length ends immediately before the first referenced object; every reference offset must be at least that length. Extra directory users acquire no mappings.

For deterministic signed bytes, the canonical encoder emits arena objects in this order with no padding: directory block; provider default-role arrays; provider `group_ceiling` frames (deduplicated by byte-identical frame on first use); claim `required` frames (same dedup); scope path bytes; principal role/override slices; principal `projected_groups` frames (same dedup). Arena end equals the last emitted byte; empty sets are present 32-byte canonical frames referenced normally.

### Budgets and checked decoding

| Limit | Value |
|---|---:|
| `MAX_IMAGE_BYTES` (entire signed image) | 1,048,576 |
| `RBAC_HEADER_LEN` | 208 |
| `MAX_ARENA_BYTES` | 786,432 |
| `MAX_REFERENCED_BYTES` (cumulative arena slice bytes per occurrence) | 2,097,152 |
| Per-set `GROUP_LIMITS` | bytes 65,536; buckets 2,048; containers 4,096; members 1,048,576; charge 720,896 |
| Cumulative per-`SetRef` decode budget (16× per-set) | bytes 1,048,576; buckets 32,768; containers 65,536; members 16,777,216; charge 11,534,336 |
| `MAX_QUOTA_PROFILES` | 65,535 (IDs `0..=65534`; no invalid wire ID) |

Every slice lookup charges its exact byte length to `MAX_REFERENCED_BYTES` on every occurrence: provider default-role slice, scope path, principal role/override blob, and every `SetRef` frame. Every `SetRef` decode also charges all five per-set limits into the cumulative set budget, even for a shared or empty 32-byte frame. Set frame length must equal its header and fit the referenced slice; bounds, canonicality, and limits run before allocating container storage. Record counts are bounded by `floor(MAX_IMAGE_BYTES / record_width)` and the exact total-length check against actual input before `try_reserve`; never allocate from an untrusted count alone. All count products and offset additions use checked arithmetic, and no large variable buffer lives on a kernel stack.

## Quota profiles and lattice

Each 24-byte quota profile contains:

| Field | Width | Meaning |
|---|---:|---|
| `sustained_bps` | `u64` | Sustained data-byte rate; zero denies data I/O |
| `burst_bytes` | `u32` | Burst allowance; zero denies data I/O |
| `max_iops` | `u32` | Metadata operation rate; zero denies metadata I/O |
| `max_stateful_fids` | `u16` | Concurrent stateful FIDs; zero forces stateless access |
| `qos_class` | `u8` | `0` critical, `1` member, `2` federated, `3` scavenger/anonymous |
| `flags` | `u8` | `ELASTIC_BORROW=0x01`, `HARD_REJECT=0x02`, `DENY_BULK_ON_CONGESTION=0x04`; other bits rejected |
| `20..24` | `zero[4]` | Reserved; must be zero |

Profile IDs `0` and `1` are mandatory and cannot be redefined:

- **0 — unlimited:** all rate/count fields at their maxima (`u64::MAX`, `u32::MAX`, `u32::MAX`, `u16::MAX`), QoS `0`, no flags. Only this canonical profile uses max values as the unlimited sentinel; stream credit advertised on the wire is still clamped to `(1 << 30) - 1`.
- **1 — default anonymous:** 2,097,152 B/s, 262,144-byte burst, 120 IOPS, zero stateful FIDs, QoS `3`, and `DENY_BULK_ON_CONGESTION`.

User profiles occupy IDs `2..=65534`; profile count is `2..=65535`; `0xFFFF` is never a valid wire ID. Structurally equal user profiles are deterministically interned. A composed effective profile need not match an interned profile: in that case the effective `quota_id` is absent (`None`), and the full composed `QuotaProfile` remains authoritative.

Each 24-byte quota binding record is:

| Bytes | Field | Rule |
|---|---|---|
| `0` | `kind` | `0` RoleDefault, `1` ProviderCeiling, `2` ScopeGuardrail, `3` PrincipalOverride, `4` RoleScopeQuota, `5` ScopeDefault |
| `1` | `scope_present` | `0` or `1`; explicit replacement for a wildcard sentinel |
| `2..4` | `scope_id` | Valid existing scope iff present, else `0` |
| `4..6` | `provider_slot` | Existing provider where the kind requires it, else `0` |
| `6..8` | `role_id` | Valid role `0..=0xFFFE` where the kind requires it, else `0` |
| `8..16` | `principal_uid` | Full-width origin UID (nonzero) iff `PrincipalOverride`, else `0` |
| `16..18` | `quota_id` | Valid profile index below `quota_profile_count` |
| `18..24` | zero[6] | All zero required |

Bindings are sorted strictly ascending and unique by selector `(kind, scope_present, scope_id, provider_slot, role_id, principal_uid)`; two records with the same selector are rejected even if their quota IDs differ. Shape rules: `RoleDefault` has no scope/provider/UID; `ProviderCeiling` has no scope/role/UID and an existing provider (slot `0` allowed); `ScopeGuardrail` and `ScopeDefault` have an existing present scope and no provider/role/UID; `RoleScopeQuota` has an existing present scope and valid role, no provider/UID; `PrincipalOverride` has an existing provider, `(provider_slot, principal_uid)` matching a PrincipalTable row, `role_id == 0`, and either an exact existing scope or an absent wildcard. The override identity key is the full-width origin UID—never a mapped UID, `u32`, or sentinel.

### Evaluation order

Effective permission returns the permission mask, an optional interned profile ID, and the full composed quota together. The fixed evaluation order is:

1. For each active role, start from its `RoleDefault` (or unlimited if none), meet matching `RoleScopeQuota` bindings along the queried scope and its ancestors for that role, then **join** the role contributions across active roles.
2. Apply `ScopeDefault` at the queried scope: when no role quota matched, it becomes the base; otherwise it is met into the role-derived quota.
3. Apply `PrincipalOverride` for non-anonymous/non-system owners: an exact-scope override wins over an absent-scope wildcard and **replaces** the derived quota.
4. Meet every ancestor `ScopeGuardrail` in the scope chain, then the `ProviderCeiling` for the context provider, and finally `QuotaProfile::default_anon()` for a real anonymous owner.
5. Evaluate the permission allow/deny rules separately alongside the resulting quota; the mask and quota are returned together.

The lattice operations are component-wise:

- **Join** for role union: if either side is the canonical unlimited profile, the result is unlimited; otherwise maximum rates/burst/IOPS/FIDs, minimum QoS class, and flags OR within the known mask.
- **Meet** for narrowing/ceilings: minimum rates/burst/IOPS/FIDs, maximum QoS class, `ELASTIC_BORROW` only when both sides set it, and strict flags (`HARD_REJECT | DENY_BULK_ON_CONGESTION`) OR.

A principal override therefore cannot escape scope guardrails, provider ceilings, or the anonymous ceiling. An unlimited profile can only be produced by the unlimited components toward the more permissive side of a join; the anonymous ceiling still meets it to the default anonymous profile.

### Debt survives policy and binding changes

A quota ID, path, binding, or policy-generation change does **not** reset a principal's meter. Debt is keyed by the full-width verified owner identity `(kind, provider_slot, u64 uid)` through `QuotaOwnerKey`, where kinds are explicit `Anonymous`, `DomainMember`, `Federated` (federated), and `System`; anonymous and system owners use `uid == 0` as an explicit kind, never a numeric sentinel. The key is never a quota profile ID, and it is never packed or truncated.

Anonymous traffic is one aggregate parent under one aggregate limiter; children cannot multiply the parent allowance. The current process-local `PrincipalMeterTable` implementation provides at most 32 bounded fairness child buckets and stores exact owner keys in bounded fixed-capacity slots. The frozen domain contract instead allocates the next free domain-coordinated anonymous child in `0..=31` at connection creation; see [Frozen domain allowance contract](#frozen-domain-allowance-contract) below. The system pool is a separate explicit owner.

An actual rate change calls `rebase_debt`, rescaling outstanding time debt instead of forgiving it:

- finite old and new rates: `new_debt = ceil(old_debt * old_rate / new_rate)`;
- an unlimited rate adds nothing to a meter and rebases nothing: the debt stays in the terms of the last finite rate and is rebased from that rate when a finite one is charged again, so a scope nothing limits cannot forget what a limited one is owed;
- a zero old or new rate leaves the time debt unchanged;
- idle slot reclamation requires elapsed debt and zero open FIDs, and a hole it leaves is never claimed ahead of a principal still on the chain: a meter is looked for through the whole chain before a slot is taken.

Reservations have exact-once commit/cancel ownership. Successful dispatch commits; failed precharge, short-read reconciliation, `Tflush`, clunk/remove, rekey, teardown, policy demotion, and deadline expiry roll back or cancel the appropriate charge. Dropping a reservation without commit/cancel deliberately leaves debt charged. Control operations such as clunk, flush, rekey, and lease control remain exempt and can progress while data meters are saturated. Deferred paced requests are bounded to 64 per session and expire or cancel exactly once. A request is held for at most `MAX_SERVER_PACE_NS` (one second) and never past its own deadline less the local execution margin; one needing longer is refused `rate limit exceeded` rather than held.

## Multi-client quota and lease coordination

**06-20 integration:** quota meter and detached-session state that coordinates multiple clients is one **domain allowance** per principal across every serving node of its domain, not per connection, per node, or per single export. The replicated domain-state service ([`domstate`](domstate.md)) owns each domain's meter table and grants time-bounded allowance leases; serving nodes spend those leases locally through the shared `DomainQuotaClient` view, with local reservation receipts, FID headroom, anonymous children, checkpoints, and four-class congestion publication. The process-local `PrincipalMeterTable` remains the local GCRA/FID enforcement table inside that view; it is no longer created by `set_rbac_policy` or an authority fallback. Host fixtures prove two-node aggregate grants, outage/expiry/control exemption, FID headroom/open count, crash liability, child allocation, and congestion deferral/refusal. The live six-guest aarch64 HVF gate (three durable-disk domstate replicas, serving nodes A/B, witness) passed twice with the required aggregate/FID/outage/expiry/recovery/anonymous/congestion/stale-checkpoint markers; its serving-node guests run the native `quotanode` agent linked to the shared `port` transport/runtime/state over a std TCP link adapter and `#S` checkpoint disks, while the kernel `#I` adapter and `ExportInstance` listener/worker wiring are host/build-tested rather than the live guest executable. The x86_64 KVM quota gate passed twice on the recorded x86_64 Linux KVM venue (`06-X64-KVM-HANDOFF.md`); the kernel `#I` adapter/listener/worker path remains host/build-tested rather than the live guest executable on both venues.

### Frozen domain allowance contract

- **One domain allowance and local spending:** one principal allowance spans every serving node of its domain. A serving node acquires a time-bounded allowance lease from the replicated domain-state service `domstate` and spends it locally; the data path makes no per-charge service call. Domain quota overshoot is bounded to **one outstanding lease per owner per serving node** (one outstanding allowance lease per principal/owner per serving node), plus the accepted few seconds of unsnapshotted debt after a crash. Control operations remain exempt and progress while data quota is exhausted; they are never refused because a data lease is spent or expired, and are never shaped into deadlock.
- **Lease record (`R9DSLES\0`):** the canonical lease record carries, in order: serving `(domain, issuer_id)`; complete quota owner key `(kind:u8, provider_slot:u16, uid:u64)`; serving `NodeId` and `node_incarnation:u64`; `LeaseId`; committing term/index; policy sequence; meter generation and relative GCRA cursor/debt durations; byte, operation, and FID-headroom grants; issue and expiry absolute times; remaining serving-node monotonic budget in ns; lease state; acquire, renew, and return request IDs; and a trailing BLAKE3 digest. No absolute local monotonic TAT is serialized. The exact byte layout, limits, and golden vectors are in [`domstate`](domstate.md).
- **Lease state and lifecycle:** state encodings are `Active=0`, `Renewing=1`, `Returning=2`, `Expired=3`, and `Revoked=4`. Valid transitions are `Active -> Renewing -> Active`, `Active|Renewing -> Returning -> Expired`, `Active|Renewing -> Expired`, and `Active|Renewing|Returning -> Revoked`. Terminal `Expired` and `Revoked` never return to `Active`, and renewal creates no second outstanding grant. Lease TTL is 30 s; renewal starts at 10 s of lease age (20 s before expiry), and a failed renewal leaves the existing allowance usable only until expiry. Unreported expired bytes and operations are treated as spent. A departed node incarnation is quarantined for 90 s before its lease can be administratively reclaimed. Acquisition, renewal, and return carry idempotency request IDs; a retry returns the original result and never mints a second grant. A new node incarnation cannot acquire while the previous incarnation's lease is outstanding.
- **FID headroom and open-FID accounting:** a FID grant is **FID headroom**, not a consumable operation count. Minting a FID moves one slot from lease headroom into the domain **open-FID** count, where it remains after lease expiry and detach. Only unused headroom returns or expires. Clunk and session expiry release used slots; migration moves used slots atomically with no release/reacquire window; policy narrowing blocks new opens without destroying existing FIDs.
- **One shared local client per serving authority:** each serving authority has one shared local `DomainQuotaClient` / allowance view across all of its exports and connections. `set_rbac_policy` must stop creating a private `PrincipalMeterTable` (Q6); the registry retains one local domain allowance client per serving authority and never installs a private replacement. The `quota_enforcer` process-wide registry retains the shared table and shared `DomainQuotaClient` per serving authority, with `try_registry_domain_for_node_key` configuring the actual credential node id/incarnation and keeping a configured identity immutable; fixture `[0xA1;16]` identities remain test helpers only.
- **Authenticated transport and lifecycle (06-20):** the serving-node `DomstateTransport` authenticates Noise IK with node credentials, fresh CRLs/current publication, exact `svc://domstate/<domain>/<cluster>` WRITE scope envelopes, bounded sealed frames, bounded endpoint/leader redirects, retryable `NoQuorum`, and idempotent request ids; every acquire/renew/return carries the actual credential serving-node ID and configured `node_incarnation`. `QuotaRuntime` acquires on demand outside all locks, renews at 10 s lease age or low byte/op headroom (30 s TTL), checkpoints every 5 s on `#S` with explicit durability, retries committed requests byte-identically on lost replies, refreshes request ids on uncommitted `NoQuorum`/rollback-invalid replies, and performs bounded clean checkpoint/return on teardown. `ExportInstance::load` requires trailing `quota=<absolute-path>` (fixture/config loaded through the publication namespace), attaches the registry client with the actual distinct node id/incarnation, installs a `QuotaWorker`, and recovers a durable checkpoint under configured `owner=` with the full liability window charged and held against the next renewal; stale replay is refused. Control requests remain exempt and progress during exhaustion, expiry, outage, congestion, and liability charge.
- **Crash liability:** local meter snapshots and **crash liability** checkpoints occur every 5 s and on clean shutdown. The checkpoint records the maximum further spend before the next checkpoint; crash recovery charges that whole bounded window before resuming, so stale snapshots cannot respend credit. Debt is stored as durations and relative GCRA state, never as absolute local monotonic TAT values. The accepted crash loss is bounded to this window plus the documented lease overshoot.
- **Anonymous children:** the domain service allocates the next free child in `0..=31` (children `0..=31` across the domain) at anonymous connection creation; the session preserves that child across rebind and migration. A new anonymous connection that cannot obtain a child fails closed; existing sessions continue. The anonymous parent remains the aggregate limiter. This is not per-host fairness, and connection churn cannot increase the parent's allowance.
- **Congestion enforcement:** congestion scales derive from the serving node's own `RateRingSnapshot` using the existing `ds::gcra` algorithm and are published coherently to every export session through `set_quota_scales`. Enforcement covers all four QoS classes (`0` critical, `1` member, `2` federated, `3` scavenger/anonymous) and `ELASTIC_BORROW`. Under heavy congestion, anonymous bulk with `DENY_BULK_ON_CONGESTION` defers only within the existing request/deadline and one-second `MAX_SERVER_PACE_NS` bound, then is refused with the quota error (status 122 when the request is a compound). Control is never shaped into deadlock.
- **Outage and restart:** a serving node that cannot reach `domstate` keeps serving on the allowance it already holds; once that allowance is spent or expired, new data operations are refused until a quorum-backed renewal arrives. Control operations remain exempt, and there is no local fallback. After a boot crash recovery or same-node restart, a node may resume a valid unexpired session and allowance from its local durable copy without waiting for the service. Cross-node adoption always requires the quorum copy, fencing generation, the required operation-journal high-water mark, and reconciliation of every pending intent.

### Current process-local implementation (host-tested; replaced as domain authority)

The following behavior is what the repository implements and host-tests today. It is preserved as execution history; the frozen contract above replaces its role as domain authority.

- **Serving-authority meter registry:** `quota_enforcer::try_registry_table_for_key` retains one `Arc<PrincipalMeterTable>` per serving authority key `(domain[16], issuer_id[16])` in a bounded process-wide registry (at most 16 authorities; fail closed when full; entries are never evicted or reset). Every export and every connection under that authority, including persistent multi-client export listeners, uses the same table so aggregate BPS, IOPS, and FID limits cannot be bypassed by opening another connection or export on that node. Different authorities never share a table. Owner keys retain complete origin/mapped/provider identity through `QuotaOwnerKey` (`kind`, `provider_slot`, `uid`, with explicit `Anonymous`, `DomainMember`, `Federated`, and `System` kinds), never a quota profile ID, packed value, or truncated ID. Anonymous traffic remains one aggregate parent with at most 32 bounded fairness child buckets under the mandatory default anonymous profile; the system pool remains a separate explicit owner. This table is process-local and forgotten at restart; it does not enforce aggregate domain totals across serving nodes.
- **Debt across reconnect, rebind, and policy changes:** the shared table is never recreated on reconnect, detached-session rebind, or successor installation. Debt for a verified full-width owner survives policy, scope, quota-profile, and binding changes; a real rate change calls `rebase_debt` to rescale outstanding time debt rather than forgiving it, with the finite-rate, unlimited-clamp, zero-rate, and idle-reclamation rules above. A valid successor installs new policy/CRL contents while preserving surviving meters and lease generations; only changed rates are rebased, and open FIDs above a reduced FID ceiling are blocked from new opens rather than destroying existing FIDs. Rebind transfers the same session debt. Under the frozen contract, the shared local `DomainQuotaClient` / allowance view replaces this table as the domain authority while preserving these survival and rebase rules.
- **Retained lease-domain hub (current implementation):** `lease::retain_domain_hub` retains one `LeaseHub` per lease domain `(domain[16], issuer_id[16])` in a bounded process-wide registry (at most 16 domains; fail closed when full; never evicted or reset). It is deliberately retained rather than constructing a fresh hub per `lease_hub()` factory call. Lease object identity is `LeaseObjectId { dev: u32, devno: u32, qid_path: u64 }`, the backend `(dev, devno, qid.path)` triple with `qid.vers` excluded because object version is not object identity. Object-scoped broker methods carry this identity; qid-path defaults `(0, 0, qid_path)` remain only for existing test doubles and qid-path-only callers. `LeaseHolder` carries full-width `(client_id, provider_slot, uid, mode)`. The hub coordinates conflict detection, revoke acknowledgements, generation fencing, and targeted `lease_clients_to_revoke` across clients, connections, and exports; coordinating one remote object across independent mounts or exports requires a server-stable backend object identity because local mount identity is insufficient. This file-cache lease hub is separate from a quota allowance lease.
- **Write-to-read downgrade and fencing (current implementation):** a policy successor that removes `WRITE` while retaining `READ` stops new writes, flushes admitted dirty state, calls `LeaseBroker::request_downgrade_object(LeaseObjectId, client_id, now_ms)`, and transitions the object to shared read only after acknowledgement. The hub fans out a write-to-read revocation and waits up to the 5 s acknowledgement bound; timeout or failure fences only the silent writer's client generation, leaving healthy siblings usable. Stale, future, or fenced lease generations fail, and CRL-only/quota-only successors preserve lease generations. Detached-session rebind preserves the hub registration, fences the old writer before new effects, and keeps open lease state and debt intact.

## Compile, sign, and publish

`domctl rbac compile` and `domctl rbac apply` are aliases for one compile/sign/self-check/publish operation; there are no separate sign and publish verbs. Mutation commands first perform a comment/format-preserving `rnix`/Rowan CST edit and then follow the same path.

```sh
# Compile the declarative source, sign the next policy sequence, and publish it.
domctl rbac compile \
  --dom lab.r9 \
  --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy \
  --key /adm/keys/da.sign

# Inspect the permission and quota derivation without publishing.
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

The signing key file contains a 32-byte seed encoded as 64 hex characters; never place its contents in commands, logs, or documentation. Quantities accept unsigned decimal plus optional binary suffixes `K`, `M`, `G`, `T`, `KiB`, `MiB`, `GiB`, or `TiB` (overflow-checked). `--qos` accepts `critical`, `member`, `federated`, `scavenger`, or `0..=3`.

### Nix schema and full-width boundary types

Nix/JSON/JavaScript boundaries represent full-width values as strings:

- `mesh.rbac.policySeq`: canonical unsigned decimal string `0..=18446744073709551615`; numeric `policySeq` and leading-zero strings are rejected by the Nix schema and compiler.
- `users.principals.<name>.uid`: canonical unsigned decimal string `1..=18446744073709551615`; never dense, reused, or an ARG-in-CRL index. Group lists accept directory labels or canonical decimal GIDs.
- `mesh.rbac.roles.<role>.groups`: directory labels or canonical decimal GIDs; role permission/scope fields remain alongside them.
- `mesh.rbac.groupCeiling` and `federation.providers.<provider>.groupCeiling`: directory labels or canonical decimal GIDs, emitted as canonical `R9IDSET\0` frames.
- `mesh.rbac.groupClaims` and provider `groupClaims`: keyed by serving GID or label, with `{ role = "..."; required = [ ... ]; }`; emitted as canonical 24-byte claim records. `required` uses the same group tokens.
- Provider `projections`: origin token to serving token mappings (attrset or list of `{ origin, serving }`), emitted as 18-byte projection records.
- Provider `mappings`: origin UID string to mapped serving UID string, or `principalOverrides.<slot>:<uid>.mappedUid`; both are canonical decimal strings with full `u64` range.
- `principalOverrides.<slot>:<uid>`: `mappedUid`, `projectedGroups`, `addRoles`, `dropRoles`, per-scope `acls` (`allow`/`deny`), and `quota`.
- `mesh.rbac.quotaProfiles`, `roles.<r>.quota`, `scopes.<s>.guardrailQuota`, `scopes.<s>.roleQuotas.<r>`, `federation.providers.<p>.ceilingQuota`, and `principalOverrides.<slot>:<uid>.quota` carry named profiles.

The former bit-map group keys, hex-bitmask claim map, and numeric `policySeq` are rejected by the Nix schema and compiler; there is no compatibility conversion. Group tokens resolve only through canonical decimal GIDs or the verified serving `R9US` directory, with `import` resolved to the exact serving group GID as described above. A policy signed with default-only quota configuration still emits a canonical `R9RBAC\0\0` image carrying the two mandatory profiles.

Publication behavior:

1. Read `users` (directory body) and `users.sig` beside the policy/output paths (defaults `/n/dom/<domain>/users` and `.sig`), verify the `R9US` directory against the trust pin derived from the signing seed/issuer/KID, and read the previous policy if present.
2. Verify the previous canonical policy with the directory and the caller's epoch, then compile against that snapshot. The compiler preserves or advances stateless epochs as described below, folds roles, claims, principals, projections, and quotas, and chooses the next signed policy sequence as `previous + 1` saturating (or `1` when no previous image exists).
3. Sign the canonical image with `encode_signed_policy` and immediately decode/verify it with `decode_and_verify` as a self-check.
4. Write the edited Nix file, if any, through `.tmp` + rename, then write the signed policy through its own `.tmp` + rename.

Each file replacement is atomic; the pair is not one distributed transaction. Publishing local artifacts also does not prove every server has reloaded them. Distribution uses the `QTLEASED` policy contract or an explicit live load. The mesh device accepts:

```text
rbac <policy-path> <64-hex-trust-public-key>
rbac-hex <hex-policy-path> <64-hex-trust-public-key>
```

The live loader reads `users` and `users.sig` beside the policy path, accepts at most 1 MiB, verifies the signed image against the current sequence floor and epoch, installs it in the stats policy seam, and attaches it to peer export sessions through the active policy handle. The key here is the public verification key, not the signing seed. A missing policy, caller, directory, or trust key fails closed with permission denied or policy refused.

### Policy update sequence

```mermaid
sequenceDiagram
    actor A as Administrator
    participant D as domctl rbac
    participant P as Domain policy store
    participant S as Export server
    participant C as Client
    A->>D: Mutation or compile/apply
    D->>P: Read verified serving directory and previous image
    D->>D: Fold roles, scopes, claims, projections, and quotas, advance full-u64 seq, sign, and self-check
    D->>P: Atomic rename edited Nix, if changed
    D->>P: Atomic rename signed R9RBAC image
    alt QTLEASED distribution
        P-->>S: Invalidate leased policy snapshot
    else Explicit live load
        A->>S: rbac or rbac-hex plus trust public key
    end
    S->>S: Verify domain, issuer/KID, pin, directory, signature, body, tables, and sequence floor
    S-->>C: Subsequent operations use the new generation
    Note over D,S: Local publication and server activation are separate evidence points
```

## Live demotion: handles, leases, and stateless epochs

The authoritative generation is `u64` in the decoded header, resolved principal context, `HandlePermit`, export `FidMeta`/`FidAction`, lease metadata, caches, and invalidation. The wire `StatefulHandle` remains eight bytes; scope, quota identity, and policy generation stay server-side. No low-32-bit comparison is valid, including across `u32::MAX`, `2^32`, `2^53+1`, and `u64::MAX`. A same-sequence reload may advance a local generation but never resets state.

- **Open handles:** `HandlePermit` carries `(scope_id: u16, open_req_perms: PermMask, validated_policy_seq: u64, quota: QuotaProfile)`. A same-generation validated FID takes the fast path. After a policy change, its next operation re-evaluates both required permissions and quota; `HandleCheck` returns `Current`, `Revalidated`, or `Denied`. A permitted handle is rebound to the new generation; a demoted operation returns permission denied without requiring a Noise reconnect or affecting unrelated users on a pooled channel.
- **Deferred operations:** a policy-generation mismatch cancels the reservation and returns an error instead of dispatching stale work. Policy swaps cancel deferred operations exactly once, re-evaluate stream credit, and fence live fids.
- **Read/write leases:** shared-read requires `READ | LEASE_READ`; exclusive-write requires `WRITE | LEASE_WRITE`. `LeaseHolder` carries `(client_id: u64, provider_slot: u16, uid: Uid, mode: LeaseMode)` full width. `lease_clients_to_revoke` audits holders conservatively and identifies only holders whose required bits were lost, allowing targeted `Tlease_revoke` and generation fencing rather than a connection storm; unaffected siblings remain.
- **Stateless immutable capabilities:** there is no per-FID server slot to recheck. Each scope record carries a nonzero `stateless_epoch`. The compiler compares old and new read permission for every principal, anonymous context, provider default/claim probe, and raw scope rule, and bumps a scope's epoch (and descendants) when `READ` was narrowed or removed. `stateless_cap_epoch_current` requires exact verified domain, exact scope ID, and exact epoch equality; there is no `authority_id & 0xFFFF` collapse, and unrelated scopes retain their epochs.
- **Quota debt:** debt is keyed by verified full-width owner identity, not by quota profile ID, and is preserved across profile/path/binding/policy changes as described above. Rate changes rebase debt; anonymous children stay bounded under one aggregate parent.

### Successor publication linearization

Canonical export listeners validate a changed publication before any state change. Listener-wide `PublicationState` checks the witness signature, `check_successor(previous)`, bounded `users`/`users.sig`/`policy`/`current.crl` verification, unified policy decode, and that the receipt did not advance while artifacts loaded. It then enters the listener-wide `Reloading` admission gate:

1. New operations stop being admitted; already-admitted operations drain within the bounded window. Their completion is the revocation linearization point, so a mutation admitted under the old publication completes before the successor takes effect and no operation observes a mixed old/new snapshot.
2. Every surviving FID's effective permissions are recomputed under the staged policy; open handles are demoted on their next protected operation or denied, deferred requests are cancelled and their quota receipts rolled back exactly once, and all affected FID metadata/scope/lease updates are prepared.
3. A policy-driven write-to-read lease downgrade is prepared and acknowledged within the bounded window; timeout fences only the affected client. CRL-only and quota-only successors preserve lease generations and surviving sessions.
4. Checkpoint, CRL, policy contents in the existing shared handle, and surviving session generations are installed atomically; the gate is then released.

Sessions whose credential, origin or mapped user, directory user, membership, leaf/parent reference, or effective-group bytes changed, or whose policy would widen an existing grant, are closed/fenced rather than continuing with widened or mismatched authority; these changes require a fresh authenticated session. Valid role/scope/quota narrowing (without identity or effective-set change) keeps the session and demotes open handles, with debt preserved and rates rebased. A missing, stale, rollback, mixed, or invalid successor is fatal and closes every session instead of continuing with the old authority. CRLs and policies keep separate sequence spaces and authorities, but an installed CRL-only successor uses this same linearization path to close sessions matched by leaf, parent, or UID revocation while preserving unaffected sessions and lease generations.

The lease-audit and stateless-epoch primitives are host-tested in `r9-rbac`; full-parity successor/demotion, shared lease downgrade/fencing, aggregate quota/debt, and multi-client rebind host suites passed in the canonical worktree. Live QEMU, minimega, and physical proof of every policy-driven lease purge, multi-client venue, or immutable-capability revocation remains unrun and is not inferred from codec or host tests.

### Quota admission and live rebase sequence

```mermaid
sequenceDiagram
    participant C as Client
    participant E as Export session
    participant P as Active R9RBAC policy
    participant Q as DomainQuotaClient allowance view
    participant S as domstate service
    C->>E: Operation with verified capability identity
    E->>P: Resolve principal, scope, and effective permission
    P-->>E: PermMask plus optional profile ID and full QuotaProfile
    E->>Q: Admit against local allowance and boundary conditions
    alt Lease missing, spent, or due for renewal
        Q->>S: Acquire or renew time-bounded allowance lease (R9DSLES)
        S-->>Q: Quorum-committed lease or refusal
    end
    Note over Q,S: Data path spends leased allowance locally with no per-charge service call
    Q->>Q: Charge bytes, operations, FID headroom, GCRA debt, and QoS scales locally
    alt Reject
        Q-->>E: Zero credit, oversize, FID limit, denial, or expired lease
        E-->>C: Rerror without uncommitted debt (status 122 for a refused compound)
    else Pace
        Q-->>E: Reservation and bounded wait (max 64 deferred per session, max one second)
        E-->>C: Dispatch once, or cancel on flush, deadline, teardown, or policy change
    else Allow
        Q-->>E: Reservation
        E-->>C: Dispatch and commit actual charge
    end
    E->>P: Install newer signed generation
    E->>Q: Re-evaluate same full-width owner identity and rebase only changed rates
    Note over P,Q: Quota ID, path, binding, or policy changes alone never reset debt
```

The lease acquire/renew step and the `DomainQuotaClient` allowance view shown above are implemented by `06-20` (host/model tests and the live six-guest quota gate; the process-local `PrincipalMeterTable` remains the local GCRA/FID enforcement table inside that view, not the cross-node domain authority). `Pace` holds the request, and the connection's loop answers it when its wait is up: the loop's read waits no longer than the earliest held reply's remaining wait, so a paced client is answered then and not at the loop's next idle tick. A frame that begins inside so short a wait is still read whole in its own time.

## CRL propagation is not an RBAC policy update

CRLs and RBAC policies have different authorities, sequence spaces, artifacts, and purposes. The canonical CRL envelope is `R9CRL\0\0\0` (176-byte header, 112-byte signed prefix under `r9 mesh crl\0`, full-width UID set and issuer-qualified serial sets); the policy is `R9RBAC\0\0`.

| Concern | Provider/local CRL | Signed RBAC policy |
|---|---|---|
| Artifact | Canonical `R9CRL\0\0\0` image (`revoked.roar` or per-provider `.deny.roar`) | `rbac.policy` (`R9RBAC\0\0`) |
| Sequence | `crl_seq: u64` | `policy_seq: u64` |
| Meaning | A certificate reference or full-width principal UID is revoked/banned | Roles, scopes, claims, projections, ceilings, provider enablement, and quotas changed |
| Typical authority | `roads` operator/quorum, or local admin for `.deny.roar` | Local Domain Authority |
| Routine role edit required? | No | Yes |
| Certificate/key compromise response | Yes, revoke identity artifacts | Not sufficient by itself |
| Live check | Provider/issuer-qualified serial reference and UID against fresh upstream and local deny sets | Re-resolve principal and re-fence handles/leases/epochs |

A master `roads` revocation can include the master UID, master serial reference, and every vaulted pairwise serial reference in one CRL update. A local deny affects only that domain. Neither requires recompiling unrelated role definitions.

On canonical export, a CRL-only successor is installed through the same validated `PublicationState` and admitted-operation linearization path as a policy successor. It closes sessions matched by leaf, parent, or UID revocation at that linearization point, preserves unaffected sessions, lease generations, and quota debt, and never changes `policy_seq`. A policy successor uses unified RBAC demotion for role/scope/quota changes and closes on identity or effective-set changes; neither sequence is compared against the other.

### CRL propagation sequence

```mermaid
sequenceDiagram
    participant O as roads operator or quorum
    participant R as roads authority
    participant M as Domain CRL mirror
    participant E as Export server
    participant C as Client
    O->>R: Revoke serial reference or UID and vaulted pairwise serials
    R->>R: Stage next crl_seq and full-width UID/serial IdSet64 bodies
    O->>R: Single Ed25519 or FROST k-of-n signature
    R-->>M: Publish canonical R9CRL image through leased mirror update
    M->>M: Verify domain, issuer, signature, body digest, sequence, and freshness policy
    C->>E: Request using an existing capability token
    E->>M: Check upstream serial/UID plus local deny set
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

Defederation is local policy, not an upstream CRL update. Canonical code carries provider enable state in both `r9-rbac::ProviderRecord` (signed policy) and `r9-roads::TrustedProvider` (local registry); deployment wiring must keep those views coherent. Both disabled paths fail closed with an empty permission ceiling and no default/claim roles.

```mermaid
sequenceDiagram
    actor A as Local domain administrator
    participant D as domctl rbac
    participant P as Signed local R9RBAC policy
    participant S as Domain verifier and export server
    participant C as Federated client
    A->>D: provider-disable for one roads provider
    D->>P: Set enabled false, advance full-u64 policy_seq, sign and publish
    P-->>S: Reload and verify the new local generation
    S->>S: Resolve disabled provider with empty permission ceiling
    C->>S: New handshake or next operation on an existing capability
    S-->>C: ProviderDisabled or permission denied
    Note over A,S: No upstream CRL edit, certificate reissue, or required pooled-socket teardown
    Note over S: Other providers and local principals are evaluated independently
```

## Rejection behavior and consumer boundaries

Production decoders contain no fallback for retired RBAC magics, version bytes, labels, body digest domains, scope hash keys, quota extension headers, directory block magics, narrow record widths, masks, numeric anonymous/federated sentinels, or `u32` UID/mapped-UID fields. Old images fail closed at the magic/header, record, SetRef, directory, signature, or budget check and cannot silently open or downgrade to anonymous.

Explicit negative coverage lives in:

- [`sys/src/lib/r9-rbac/tests/canonical_codec.rs`](../../sys/src/lib/r9-rbac/tests/canonical_codec.rs), [`membership.rs`](../../sys/src/lib/r9-rbac/tests/membership.rs), and [`quota.rs`](../../sys/src/lib/r9-rbac/tests/quota.rs): header/label/digest/directory rejection, layout budgets, lattice, owner keys, and membership resolution.
- [`domctl` RBAC gates](../../sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs), [`rbac_membership.rs`](../../sys/src/libstd_r9/examples/domctl/tests/rbac_membership.rs), and [`r9-nixcfg` RBAC tests](../../sys/src/lib/r9-nixcfg/tests/rbac.rs): compiler/Nix field rejection, decimal-string sequences/UIDs, and canonical fixtures.
- [`tools/perm-suites/tests/canonical_rejections.rs`](../../tools/perm-suites/tests/canonical_rejections.rs): old magics/labels/versions/directory/quota extension/narrow records rejected end to end.
- Consumer regressions in [`fossil`](../../fossil/tests/rbac.rs), [`fossilsrv`](../../sys/src/libstd_r9/examples/fossilsrv/tests/handler.rs), [`port`](../../port/tests/exportfs_rbac_reclaim.rs), [`upas`](../../sys/src/libstd_r9/examples/upas/tests/mailfs.rs), `chat-rs`, `meshviz`, and `r9-infer`.

The canonical policy is consumed consistently by:

- **Fossil/fossilsrv:** signed policy + verified serving directory; explicit `RbacCaller` with provider slot, full origin UID, and granted `IdSet64`; `rbac-reload` swaps atomically and re-fences open handles. 9P attach names remain unverified native-only; foreign callers are passed from verified transport/policy fixtures.
- **Export and quota enforcement:** `exportfs` resolves `VerifiedIdentity` and policy context before dispatch; `quota_enforcer` keys debt by full-width owner, shares one process-local meter table per serving authority across that node's exports/connections, enforces byte/IOPS/FID limits, and drives bounded deferred pacing. The retained lease-domain hub coordinates multi-client conflicts, downgrade, and generation fencing. The registry retains one shared local `DomainQuotaClient` / allowance view per serving authority alongside the local meter table, with host-tested reservation/FID/crash/child/congestion paths and a live aarch64 six-guest two-serving-node gate green twice plus x86_64 KVM green twice on the recorded venue (kernel `#I` adapter/listener wiring host/build-tested on both venues).
- **Remote execution:** `cpusrv` canonical `Service::Rexec` admission uses unified RBAC identity, directory membership, `cpu_access` group authorization, and fresh witnessed policy/CRL state for `rexexec`; server per-packet/idle guards recompute the admission binding and close the transport on revocation, while the profile-only client claims no independent CRL guard. It does not fabricate a command-process quota from FID, byte-I/O, or stream meters. Listener/session caps and 65,536-byte record bounds are enforced directly.
- **Mail and chat:** `upas::MailFs` and `chat-rs` compile canonical `DecodedPolicy` instances with explicit principals and scope/role rules; live policy reload refuses a lower `policy_seq`.
- **Mesh telemetry and meshviz:** `meshviz` and the inference capability bridge preserve explicit provider/principal/mapped UIDs, auth tiers, effective permission masks, and full `u64` policy sequences; they do not derive identity from unauthenticated names.
- **Roads:** `r9-roads` verifies canonical credentials/CRLs and resolves full-width `FederatedIdentity` through explicit PrincipalTable rows and projection sets before local RBAC; see [Roads federation](roads.md).

## Verification and remaining work

| Area | Current implementation | Host coverage and boundaries |
|---|---|---|
| Unified codec, directory binding, DAG, lattice, compiler | `R9RBAC\0\0`, 208-byte header, `R9GROUP\0` directory block, full-width types, quota lattice, Nix schema/compiler, `domctl rbac` | Host suites listed above passed in the canonical full-parity worktree, covering codec, budget, negative, compiler, parity, and consumer behavior. Formal cross-architecture venue evidence is not implied by host tests. |
| Open-handle, lease, stateless-epoch fencing | `HandlePermit`, `LeaseHolder`, `lease_clients_to_revoke`, `stateless_cap_epoch_current`, compiler epoch bumps, retained lease-domain hub, write-to-read downgrade/fencing | Host suites passed for successor demotion, shared lease conflicts, acknowledged downgrade/timeout fencing, stateless epochs, and detached rebind/debt preservation. No QEMU, minimega, or physical venue proof of every policy-driven lease purge or immutable-capability revocation is recorded. |
| Quota admission, debt, deferred pacing (current process-local implementation) | `PrincipalMeterTable`, `QuotaOwnerKey`, process-local serving-authority meter registry, exact-once reservations, 64-entry deferred table, replacement stream credit | Host suites passed for admission/rebase/rollback/cancel, per-node aggregate multi-client/domain-separated meters, and debt surviving reconnect/rebind/successor. These results cover one kernel's table only and are not cross-node domain evidence. Throttled shaping under load and live multi-persona venue evidence remain pending. |
| Domain allowance, lease lifecycle, and outage behavior (06-20) | `domstate`, `R9DSLES\0`, `DomainQuotaClient`, live Noise/envelope transport and background runtime, one shared local allowance view per serving authority, 30 s TTL/10 s renewal/5 s checkpoint, acquire/renew/return, one outstanding lease per owner per serving node, `set_rbac_policy` without a private table, no local fallback, `quota=` listener config | Host suites (`domain_quota`, `quota_live`, `exportfs_rbac_reclaim`) prove two-node aggregate grants, transport auth/scope/redirect/frame refusal, lost-reply idempotency, `NoQuorum` retry, local no-RPC charges, outage/expiry refusal, control exemption, renewal and liability hold; live aarch64 HVF six-guest gate passed twice and x86_64 KVM six-guest gate passed twice on the recorded venue with aggregate/FID/outage/expiry/recovery/anonymous/congestion/stale-checkpoint markers (serving nodes run shared `port` runtime over native guest adapter; kernel `#I`/listener wiring host/build-tested on both venues). |
| FID headroom and open-FID accounting (06-20) | FID headroom separated from domain open-FID count; mint/clunk/session-expiry/migration move; policy narrowing blocks only new opens; exportfs links domain FID tokens | Host `domain_quota` and exportfs pins prove headroom, used-slot persistence at expiry/detach, clunk release, narrowing, atomic migration, and end-to-end FID release on clunk; live aarch64 HVF six-guest gate passed twice (full two-node FID grant saturation, clunk/double-clunk, narrowing, detach/expiry survival, session expiry once). |
| Crash liability and restart recovery (06-20 host integration) | Local checkpoints; bounded liability window charged on recovery; stale replay refusal; store I/O outside allowance lock; durations/relative GCRA only | Host `domain_quota` crash-boundary and stale-replay pins pass; no QEMU power-cut/restart evidence for the live allowance path. |
| Anonymous domain children and congestion enforcement (06-20 host integration) | Domain-coordinated children `0..=31` preserved across rebind/migration; four QoS classes; `ELASTIC_BORROW`; `DENY_BULK_ON_CONGESTION`; `RateRingSnapshot`-derived coherent scales; bounded bulk deferral then quota refusal; control exemption | Host pins prove child binding/rebind/exhaustion, parent aggregate bound, publisher coherence, heavy-congestion deferral/refusal, and control progress; the live six-guest quota gate exercises anonymous children/congestion markers through the shared `port` runtime, while the kernel `#I` listener path and the integrated three-replica/two-serving-node live driver are not claimed as a live kernel gate (integrated venue recorded SKIPPED in `06-24-EVIDENCE.md`). |
| CRL and defederation | Canonical `R9CRL\0\0\0` verification, freshness/sequence checks, provider disable, CRL-only successor closure preserving leases/debt | Host `r9-roads`/`roadssrv`/`perm-suites` and export successor suites passed; no full `roadssrv` QEMU, minimega, or physical federation/defederation gate recorded. |
| Remaining venues | Native host implementations exist for x86_64 and aarch64 | Host/model suites and the recorded aarch64/x86_64 six-guest quota gates cover the implemented quota path; the integrated three-replica/two-serving-node live driver is SKIPPED; minimega, physical authorization/venue runs, and live physical power-loss remain unrun and unclaimed. Do not infer them from pre-cutover ledger entries. |

The named verification matrix in [`domstate`](domstate.md) is executed at the host/model and recorded QEMU venue levels described in `06-24-EVIDENCE.md`; skipped venues (integrated live driver, physical/minimega, live certified migration) remain explicit non-passes. Existing commands below reproduce the host-tested implementation:

Useful reproduction commands:

```sh
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path tools/perm-suites/Cargo.toml
cargo test -p fossil --test rbac
cargo test -p port --test exportfs_rbac_reclaim
cargo test -p port --test quota_enforcer
cargo test -p port --test certified_export_parity
cargo test -p port --test exportfs_multi_client
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml --test rexec_parity
```

## 06-19 implementation seam (host evidence; extended by 06-20)

The serving-node quota client seam and canonical replicated allowance/session/journal/migration records now exist in `sys/src/lib/r9-domstate` and `port/src/domain_quota.rs`, with a deterministic `domstate` state machine in `sys/src/libstd_r9/examples/domstate/src/state.rs`. Local checkpoints charge the full uncheckpointed spend window on recovery; `06-20` switched request admission through the shared `DomainQuotaClient` allowance view and added the live six-guest quota gate (aarch64 HVF and x86_64 KVM recorded twice). The live serving-node guests run the native `quotanode` agent over the shared `port` transport/runtime/state and `#S` checkpoint disks; the kernel `#I` adapter and `ExportInstance` listener/worker wiring are host/build-tested, and no live certified migration claim follows from this seam.
