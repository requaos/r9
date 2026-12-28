# Unified RBAC and Quota Contract

Status: canonical contract updated for the 2026-12-28 mesh/RBAC cutover. The full byte and evaluator contract is [Unified RBAC design contract](../../../.planning/wp0/rbac.md) and the reader-facing guide is [RBAC and quotas](../../mesh/rbac-and-quotas.md).

## 1. One canonical policy image

- Magic is exactly `R9RBAC\0\0` (`52 39 52 42 41 43 00 00`), with bytes `8..10` reserved zero. Any nonzero former version byte is rejected.
- The signed header is **208 bytes**. Bytes `0..144` are signed with Ed25519 domain `"r9 rbac hdr sig\0"`; the body digest at `112..144` is `BLAKE3("r9 rbac body\0" || raw[208..])`; bytes `144..208` hold the 64-byte Ed25519 signature.
- Header fields include full-`u64` `policy_seq` (`16..24`), `issuer_kid` (`10..12`), `issued_epoch`/`min_valid_epoch` (`24..28`), explicit `anon_perm_ceiling` and `anon_flags`/`anon_role_id`, domain hash, section counts, arena length, full 128-bit `issuer_id`, and body digest.
- Fixed body order after byte `208`:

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

Sections are ProviderTable (48B records), ClaimTable (24B), ScopeTrieTable (24B), ScopeRoleMatrix (8B), PrincipalTable (40B), QuotaProfileTable (24B), QuotaBindingTable (24B), ProjectionTable (18B), and IndexArena. There is no extension header and no quota-extension magic.

- The IndexArena begins with the signed directory label block: 56-byte prefix (`R9GROUP\0`, group label count, user label count, full-`u64` directory sequence, 32-byte directory body digest), followed by Plan 9 user labels in PrincipalTable row order and strictly increasing `(gid: u64, label)` group labels. The block must agree exactly with the verified serving `R9US` directory. Every `SetRef` offset must be at least the block length and point to exactly one canonical `R9IDSET\0` frame; zero-length or partial frames are invalid. Repeated references are charged on every occurrence.
- Primitive widths: full-width `Uid` `u64` (nonzero), full-width `Gid` `u64` (any value including `0`, `63`, `64`, `2^32+1`, and `u64::MAX`), `Domain` 16 bytes, nonzero `IssuerId` 16 bytes, `CertificateRef` 40 bytes, `Principal` 40 bytes with explicit kind (`0=Anonymous`, `1=Node`, `2=User`), `SetRef` 8 bytes, `PermMask` 2 bytes with bits `0..=12` and bits `13..=15` zero.
- Limits: image ≤1,048,576 bytes; arena ≤786,432; cumulative referenced bytes ≤2,097,152; per-set `GROUP_LIMITS` (bytes 65,536; buckets 2,048; containers 4,096; members 1,048,576; charge 720,896); cumulative set budget across every `SetRef` occurrence is 16× per-set (bytes 1,048,576; buckets 32,768; containers 65,536; members 16,777,216; charge 11,534,336); quota profile count is `2..=65535` (IDs `0..=65534`, no `0xFFFF` wire ID). All count products/offsets use checked arithmetic before allocation.

Decoders verify expected domain, issuer/KID pin, signature, body digest, sequence floor, epoch bounds, all zero/reserved bytes, exact lengths, table ordering/uniqueness, SetRef canonicality/budgets, and directory-block agreement before allocating tables. Old RBAC magics, version bytes, labels, body digest labels, scope-hash keys, directory magics, narrow records, masks, sentinels, and UID/mapped-UID truncation fail closed.

## 2. Principal, scope, and group resolution

- Scope modes are `0 PosixGroupSet` (full-width owner/group/other checks against effective serving `IdSet64`), `1 ExplicitAcl`, and `2 IntersectPosix9P`. Scope IDs are dense `0..scope_count-1`; scope `0` is `/` with parent `0`. Scope path hashes use `Keyed_BLAKE3(key = domain_hash[16] || "r9 rbac scope\0\0\0", msg = "r9 scope tpht" || canon_path)[0..8]` little-endian.
- Role rules are `(scope_id, role_id, allow, guard_deny)` sorted by `(scope_id, role_id)`. The compiler folds the role DAG, scope inheritance, narrowing, guardrails, claims, and provider defaults into these rules and closed role lists; runtime performs no recursive role walk.
- Effective permission is `((role_net | user_allow) - user_deny) & provider_perm_ceiling`, where `role_net = union(active role allows) - union(active role guards)`. Direct allow can restore a guardrail-denied bit; direct deny wins; provider ceiling is final; a disabled provider has an empty ceiling and no default/claim roles; anonymous uses explicit header ceiling/role.
- Each PrincipalTable row is keyed by `(provider_slot, full-width origin uid)` and carries `mapped_uid` (full-width serving UID), `projected_groups: SetRef`, flags `HAS_EXPLICIT_ROLES`/`HAS_DROP_ROLES`, folded roles, and sorted per-scope overrides. Slot `0` requires `mapped_uid == uid`; every mapped UID has a serving directory user row and is unique; foreign mapped UIDs cannot collide with local UIDs. A verified user absent from PrincipalTable is denied.
- Provider records carry `group_ceiling: SetRef` (serving GIDs, a limit not a grant), `allowed_perm_ceiling`, `enabled`, `crl_fail_closed`, `default_roles`, and `max_crl_staleness_sec`. Claims are `(provider_slot, role_id, gid, required: SetRef)`; a claim activates only from the effective serving group set when `gid` and every member of `required` are present, and is suppressed by `HAS_DROP_ROLES`.
- Foreign group mapping is explicit: each 18-byte projection `(provider_slot, origin_gid, serving_gid)` is foreign-only, sorted by `(provider_slot, origin_gid)`, and one origin GID cannot select multiple targets. Effective foreign groups are the projected serving GIDs from `Gcred` intersected with `provider.group_ceiling ∩ principal.projected_groups`. No numeric coincidence, implicit projection, hash-derived UID, high-bit partition, packed `(slot << 32) | uid`, or transient guest exists.
- The verified serving `R9US` directory is the sole source of user/group labels. Compiler group tokens are canonical decimal GIDs or exact directory labels; `import` resolves to the exact serving group row named `import` (never a user row named `import`) and fails if absent.

## 3. Quota profiles, bindings, and lattice

- 24-byte `QuotaProfile`: `sustained_bps: u64`, `burst_bytes: u32`, `max_iops: u32`, `max_stateful_fids: u16`, `qos_class: u8` (`0..=3`), `flags: u8` (`ELASTIC_BORROW=0x01`, `HARD_REJECT=0x02`, `DENY_BULK_ON_CONGESTION=0x04`), `zero[4]`.
- Profile `0` is exactly unlimited (`u64::MAX`, `u32::MAX`, `u32::MAX`, `u16::MAX`, QoS `0`, flags `0`); profile `1` is exactly default anonymous (`2_097_152`, `262_144`, `120`, `0`, QoS `3`, flags `0x04`). User profiles `2..` must be unique and are interned by the compiler; an effective composed profile that does not match an interned profile carries `quota_id: None` with the full profile authoritative. Stream-credit wire advertisement remains clamped to 30 bits (`(1 << 30) - 1`).
- 24-byte `QuotaBinding`: `kind: u8` (`0 RoleDefault`, `1 ProviderCeiling`, `2 ScopeGuardrail`, `3 PrincipalOverride`, `4 RoleScopeQuota`, `5 ScopeDefault`), `scope_present: u8` (explicit replacement for a wildcard sentinel), `scope_id: u16`, `provider_slot: u16`, `role_id: u16`, `principal_uid: u64` (full-width origin UID for `PrincipalOverride`), `quota_id: u16`, `zero[6]`. Bindings sort by `(kind, scope_present, scope_id, provider_slot, role_id, principal_uid)` with no duplicate selector; `PrincipalOverride` requires a matching PrincipalTable row.
- Lattice: **join** returns unlimited if either side is unlimited, otherwise max rates/burst/IOPS/FIDs, min QoS, flags OR; **meet** takes min rates/burst/IOPS/FIDs, max QoS, `ELASTIC_BORROW` AND, and strict flags (`HARD_REJECT|DENY_BULK_ON_CONGESTION`) OR.
- Evaluation order: (1) for each active role start at its `RoleDefault` or unlimited, meet matching `RoleScopeQuota` along the scope ancestry for that role, join roles; (2) `ScopeDefault` at the queried scope is the base when no role quota exists, otherwise meets into it; (3) `PrincipalOverride` (exact scope preferred over absent-scope wildcard) replaces the derived quota for non-anonymous/non-system owners; (4) meet every ancestor `ScopeGuardrail`, then `ProviderCeiling` for the context provider, then `default_anon()` for a real anonymous owner; (5) evaluate permissions alongside the quota and return mask, optional profile ID, and full quota together.

## 4. Full-width sequence, fencing, and debt

- `policy_seq` is `u64` from the header through `DecodedPolicy`, resolved principal contexts, `HandlePermit`, export `FidMeta`/`FidAction`, lease metadata, caches, and invalidation. Comparisons are full width across `u32::MAX`, `2^32`, `2^53+1`, and `u64::MAX`; stale sequences are rejected. Same-sequence reloads may advance a local generation but never reset state.
- `StatefulHandle` remains 8 bytes on the wire; scope, quota identity, and policy sequence stay server-side. Open handles carry `(scope_id: u16, open_req_perms: PermMask, validated_policy_seq: u64, quota: QuotaProfile)` and re-evaluate to `Current`/`Revalidated`/`Denied` on policy advance.
- Lease audit holders carry `(client_id: u64, provider_slot: u16, uid: Uid, mode: LeaseMode)`; shared-read requires `READ | LEASE_READ`, exclusive-write requires `WRITE | LEASE_WRITE`, and only holders whose required bits were lost are revoked.
- Each scope carries nonzero `stateless_epoch`; the compiler bumps it and descendants when `READ` is narrowed for principals, anonymous, provider probes, or raw rules. Stateless capability checks require exact verified domain, scope ID, and epoch equality; there is no narrowed-authority-ID collapse.
- Debt is keyed by verified full-width owner identity `(kind, provider_slot, full u64 uid)` in `QuotaOwnerKey` (`Anonymous`, `DomainMember`, `Federated`, `System`), never by quota profile ID. Anonymous traffic is one aggregate parent with at most 32 bounded fairness children; system pool is separate. A rate change calls `rebase_debt` preserving outstanding time debt; profile/path/binding/policy changes alone never reset it. Reservations commit/cancel exactly once; short-read reconciliation and teardown/flush/rekey/policy-change cancel exact charges; deferred pacing is bounded to 64.
- `R9MS` carries a checked `u32` encoding of `policy_seq` (overflow returns `PolicySeqOverflow`, never truncates silently); `R9CF0001` carries the full `u64`.

## 5. Canonical `mesh.rbac` configuration

- `mesh.rbac.policySeq` is a canonical unsigned decimal string `0..=18446744073709551615`; numeric values and leading-zero strings are rejected by the Nix schema and compiler.
- `users.principals.<name>.uid` is a canonical unsigned decimal string `1..=18446744073709551615`; it is full-width, never dense, reused, or an ARG-in-CRL index.
- Group configuration uses directory labels or canonical decimal GIDs: `roles.<r>.groups`, `groupCeiling`, `groupClaims.<gid>.{ role, required }`, `projections`, and `principalOverrides.<slot>:<uid>.{ mappedUid, projectedGroups, addRoles, dropRoles, acls, quota }`. Provider `mappings` maps origin UID strings to mapped UID strings. Former group-mask keys, hex claim maps, and narrow/numeric IDs are rejected.
- `quotaProfiles`, `roles.<r>.quota`, `scopes.<s>.guardrailQuota`, `scopes.<s>.roleQuotas.<r>`, provider `ceilingQuota`, and principal override quota reference named profiles. Quantities use one shared overflow-checked parser: unsigned decimal plus optional `K`, `M`, `G`, `T`, `KiB`, `MiB`, `GiB`, or `TiB` binary suffixes. QoS accepts `critical|member|federated|scavenger` or `0..=3`.
- `domctl rbac` validates/extracts the Nix CST, folds roles/scopes/claims/quotas, preserves stateless epochs, signs with `encode_signed_policy`, self-checks with `decode_and_verify`, and publishes atomically. Default-only quota configuration still emits a canonical `R9RBAC\0\0` image with profiles `0` and `1`.

## 6. Acceptance and rejection

- Canonical codec/vector tests cover valid round trips, header/body/reserved checks, directory binding, budget boundaries, canonical ordering, and full-width UID/GID/sequence/SetRef values.
- Negative tests cover former RBAC magics/versions, body/digest/signature labels, directory-block magics, quota-extension magic, narrow records/masks/sentinels, wrong domain/issuer/KID/directory sequence/digest/labels, `import` resolution mistakes, unsorted/duplicate records, malformed/truncated sets, and over-budget images/arena/referenced/set usage.
- Consumer regressions cover `fossilsrv`/`port::mesh` loader refusal of old images, `fossil`, `exportfs`, `chat-rs`, `upas`, `perm-suites`, `domctl`, `r9-nixcfg`, and `nixcfg-parity` using canonical fixtures only, including default-only quota emission and rejection of retired Nix keys.
