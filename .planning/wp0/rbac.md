# Agent C frozen contract — unified full-width RBAC

Status: WP0 frozen design. No production code changed.
Depends on: WP0 identity naming for `IdSet64`, `Uid`, `Gid`, `Domain`, `IssuerId`, `CertificateRef`, and the verified serving `R9US` directory. This file freezes every RBAC byte, label, limit, evaluator rule, and rejection case. The old RBAC formats are deliberately not readable.

## 1. Names, magics, and domain labels

One unversioned policy format serves membership, role/scope authorization, foreign projection, directory labels, and quotas. There is no `V2` policy type, no `v1` compatibility mode, and no extension magic.

| Surface | Old | Canonical |
|---|---|---|
| Policy magic (8 bytes) | `R9RBAC01`, `R9RBAC02` (two incompatible layouts) | `R9RBAC\0\0` (`52 39 52 42 41 43 00 00`) |
| Version field | `u16` 1 or 2 at `8..10` | `zero[2]` at `8..10`; any nonzero rejected |
| Header size | 160 (quota-bearing), 192 (membership) | **208 bytes** |
| Header signature label | `r9 rbac hdr sig`, `r9 rbac hdr sig v2\0` | `r9 rbac hdr sig\0` (16 bytes) |
| Body digest | `BLAKE3("r9 rbac body v1" \|\| body)`, or raw unkeyed BLAKE3 | `BLAKE3("r9 rbac body\0" \|\| raw[208..])` |
| Scope path hash key label | `"r9 rbac scope v1"` | `"r9 rbac scope\0\0\0"` (16 bytes, NUL-padded key half) |
| Scope path hash message | `"r9 scope tpht"` | unchanged `"r9 scope tpht"` |
| Directory label block magic (arena `0..8`) | `R9GROUP1` | `R9GROUP\0` (`52 39 47 52 4f 55 50 00`) |
| Quota extension header | `R9QE0001` (32-byte extension between Principal and Arena) | removed; quotas are fixed sections 5 and 6 |
| Rust codec API | `encode_signed_policy`, `encode_signed_policy_v2`, `decode_and_verify`, `decode_and_verify_v2`, `DecodedPolicyV2`, `allow_v2`, `default_v1`, `rbac_v1_policy` | `encode_signed_policy` and `decode_and_verify` only; one `DecodedPolicy` containing directory, membership, role/scope, and quota views |
| Scope mode | `ScopeMode::LegacyGroups64 = 0` | `ScopeMode::PosixGroupSet = 0` (same byte value, full-width set membership); `ExplicitAcl = 1`; `IntersectPosix9P = 2` |
| Provider group ceiling | `allowed_groups64_ceiling: u64` | `group_ceiling: IdSet64` at provider `20..28` (`SetRef`) |
| Principal projected groups | `projected_groups64: u64` | `projected_groups: IdSet64` at principal `20..28` (`SetRef`) |
| Principal identity fields | `principal_uid: u32`, `mapped_local_uid: u32` | `uid: Uid` (u64) and `mapped_uid: Uid` (u64); explicit mapping |
| Claim map | 16-byte `ClaimMapRecord` with `claim_bit_index`, `required_mask: u64` | 24-byte group-to-role claim: `slot`, `role`, `gid:u64`, `required:SetRef` |
| Anonymous / federated sentinels | `ANON_UID = 0xFFFF_FFFF`, `ANON_ROLE_ID = 0xFFFF`, `FEDERATED_UID_HIGH_BIT`, `derive_federated_local_uid` | none: explicit `Principal` kind, explicit header anonymous flag/role, explicit `(provider_slot, uid)` mapping. Delete high-bit partition and hash-derived UIDs. |
| Nix `mesh.rbac.groups64` | name -> bit 0..63 | removed; group names resolve through the verified serving `R9US` directory |
| Nix `roles.*.groups64` | list of bit-map names | `roles.*.groups` (directory label or canonical decimal GID) |
| Nix `allowedGroups64Ceiling` / `roadsProviders.*.allowedGroups64Ceiling` | list of bit-map names | `groupCeiling` (directory label or canonical decimal GID) |
| Nix `claimRoleMap` hex bitmask | keyed by numeric mask | `groupClaims`: keyed by serving GID/label with `{ role, required }`; emitted as canonical claim records |
| Nix `mesh.rbac.policySeq` | `types.ints.u32` | canonical decimal string `0..18446744073709551615`; full u64 on wire |
| `users.principals.*.uid` | `types.ints.u32`, dense 32-bit CRL index | canonical unsigned decimal string `1..18446744073709551615`; never dense or reused; not an ARG-in-CRL index |
| README/config description | `R9RBAC02 full u64 on wire; config is u32-bounded` | canonical unversioned format; full u64 in strings at Nix/JSON/JS boundaries |

Fixed central constants, labels, and record widths are owned by `r9-rbac::wire` (with identity constants re-exported or referenced from the WP0 central identity owner, never duplicated in `domctl`/`port`/`fossil`).

Fixtures to regenerate from canonical generators: `sys/src/lib/r9-rbac/tests/{membership,quota}.rs`, `src/membership/writer/tests.rs`, `domctl/tests/rbac_{domctl_gates,membership}.rs`, `fossil/tests/rbac.rs`, `fossilsrv/tests/handler.rs`, `port/tests/{exportfs_rbac_reclaim,mesh_stats_namespace,audit_t2a_exportfs}.rs`, `upas/tests/mailfs.rs`, `tools/perm-suites`, `gates/mesh/rbac-telemetry*.nix`, `gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix`, and `xtask/fixtures/desktop/mesh/*` directory/users fixtures. Old names remain only in negative tests and historical records.

## 2. Primitive wire types

All integers are unsigned little-endian. No implicit alignment, padding, terminators, or trailing bytes. Offsets are range `[start,end)` from the start of the containing object or arena as stated.

| Type | Size | Layout |
|---|---:|---|
| `Uid` | 8 | `u64`; valid `1..=u64::MAX`; `0` invalid. Never anonymous. |
| `Gid` | 8 | `u64`; every value `0..=u64::MAX` is valid, including 0, 63, 64, 2^32+1, and `u64::MAX`. |
| `Domain` | 16 | opaque domain hash bytes. |
| `IssuerId` | 16 | nonzero 128-bit ID; `[0;16]` invalid. Ordering is byte-lexicographic. |
| `CertificateRef` | 40 | `0..16` domain, `16..32` issuer ID, `32..40` serial `u64` (`1..=u64::MAX`). Sort tuple `(domain, issuer_id, serial)`. KID is a key selector, not part of the ref. |
| `Principal` | 40 | `0` kind (`0=Anonymous`, `1=Node`, `2=User`; other invalid), `1..8` zero[7], `8..24` domain[16], `24..40` body. Anonymous: body zero[16], domain zero[16]. Node: domain[16], node ID[16]. User: domain[16], UID `u64` at `24..32`, zero[8] at `32..40`; UID must be nonzero. |
| `SetRef` | 8 | `0..4` arena byte offset `u32`, `4..8` frame length `u32`. Absolute from IndexArena byte 0. Length must be nonzero and equal the exact canonical `IdSet64` frame length; offset must be `>= directory_block_len` and `offset+length <= arena_byte_len`. The target must be exactly one canonical WP1 set frame (empty set is its 32-byte header, never a missing/zero-length reference). |
| `PermMask` | 2 | bits `0..=12` as today (`WALK` through `DELEGATE`); bits `13..15` zero. |

`Principal::User` is the only principal kind admitted to the policy PrincipalTable rows. `Principal::Node` is not silently mapped to a user or anonymous context; a node credential receives no user/group grants from user RBAC. Anonymous is an explicit kind with explicit header fields; an absent, invalid, or unverified credential is rejected, never treated as an anonymous grant. A local drop to `none` remains accountable and is not migrated.

Canonical text rules carried into CLI/Nix/JSON: IDs are uppercase-free canonical unsigned ASCII decimal (1–20 digits, no sign/leading zero, checked through `18446744073709551615`), or 32 lowercase hex digits for binary IDs. No floats, no packed `(slot << 32) | uid`, no hash-derived UIDs.

## 3. Unified header — exactly 208 bytes

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | magic | exact `R9RBAC\0\0` |
| `8..10` | zero[2] | former version field; all zero required |
| `10..12` | `issuer_kid: u16` | nonzero signing key ID; must match trusted root/directory KID |
| `12..16` | `flags: u32` | all zero required (no writable ignored bits) |
| `16..24` | `policy_seq: u64` | nonzero; full `u64`; compare full width everywhere; `>= min_accepted_seq` |
| `24..26` | `issued_epoch: u16` | `min_valid_epoch <= issued_epoch <= current_epoch` at admission |
| `26..28` | `min_valid_epoch: u16` | policy/credential epoch floor |
| `28..30` | `anon_perm_ceiling: u16` | permission bits only; reserved bits zero |
| `30..32` | `anon_flags: u16` | bit 0 `ANON_HAS_ROLE`; bits `1..15` zero |
| `32..48` | `domain_hash: [u8;16]` | serving domain; must equal expected domain and trusted directory domain |
| `48..52` | `provider_count: u32` | table count; checked against image bounds |
| `52..56` | `claim_count: u32` | table count |
| `56..60` | `scope_count: u32` | table count; scope IDs are dense `0..scope_count-1` |
| `60..64` | `rule_count: u32` | table count |
| `64..68` | `principal_count: u32` | table count |
| `68..72` | `projection_count: u32` | table count |
| `72..76` | `quota_profile_count: u32` | `2..=65535` |
| `76..80` | `quota_binding_count: u32` | table count |
| `80..84` | `arena_byte_len: u32` | exact IndexArena length, `<= 786432` |
| `84..86` | `anon_role_id: u16` | if `ANON_HAS_ROLE` set: valid role ID `0..=0xFFFE`; if clear: must be `0` |
| `86..88` | zero[2] | all zero required |
| `88..104` | `issuer_id: [u8;16]` | nonzero stable issuer ID; must match trusted root/directory issuer ID |
| `104..112` | zero[8] | all zero required |
| `112..144` | `body_blake3: [u8;32]` | `BLAKE3("r9 rbac body\0" \|\| raw[208..])` |
| `144..208` | `ed25519_sig: [u8;64]` | Ed25519 over `"r9 rbac hdr sig\0" \|\| raw[0..144]` |

Signature coverage includes the body digest; body digest covers the complete body (all tables and arena) with its purpose label. Verify strict Ed25519, constant-time digest comparison, exact length, all zero fields, and domain/issuer/KID pin agreement before allocating tables.

`ANON_HAS_ROLE=1` reserves `anon_role_id` exclusively for the synthetic anonymous scope-rule role. It must not appear in provider default roles, claims, principal role lists, or quota role bindings. Anonymous evaluation uses that role only if present, plus `anon_perm_ceiling`, plus the mandatory `defaultAnon` quota meet. `ANON_HAS_ROLE=0` means no anonymous scope rules; the anonymous ceiling still applies to the empty allow set.

Trust/admission: `decode_and_verify` takes the expected serving domain hash, inclusive full-u64 sequence floor, current epoch, an independently pinned serving `RootPin`, and a verified serving directory (`VerifiedDirectory`). Require policy header domain/issuer ID/KID and directory root identity all equal the pin; require the arena directory block to agree exactly with the verified directory sequence, digest, and labels. A policy signed by a different key, wrong issuer, wrong KID, stale sequence, or mismatched directory is rejected. No closure/lookup fallback that ignores issuer ID or directory agreement.

## 4. Body section order and fixed records

Body begins at byte `208`. All section lengths use checked arithmetic before allocation; the exact EOF check is:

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

| Section | Bytes | Record width | Record |
|---:|---|---:|---:|---|
| 0 | `S0..S1` | 48 | ProviderTable |
| 1 | `S1..S2` | 24 | ClaimTable |
| 2 | `S2..S3` | 24 | ScopeTrieTable |
| 3 | `S3..S4` | 8 | ScopeRoleMatrix |
| 4 | `S4..S5` | 40 | PrincipalTable |
| 5 | `S5..S6` | 24 | QuotaProfileTable |
| 6 | `S6..S7` | 24 | QuotaBindingTable |
| 7 | `S7..ARENA` | 18 | ProjectionTable |
| 8 | `ARENA..EOF` | variable | IndexArena |

There is no section tag or extension header. Counts are exact; no section may overlap, be omitted, or have trailing bytes. No table count allocates memory before the total-length check against actual input and `MAX_IMAGE_BYTES`.

### Section 0 — Provider record (48 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..2` | `provider_slot: u16` | strictly ascending; exactly one slot `0` (local serving domain) |
| `2` | `enabled: u8` | 0 or 1; slot 0 must be 1 |
| `3` | `crl_fail_closed: u8` | 0 or 1; slot 0 must be 1 |
| `4..20` | `provider_domain_hash: [u8;16]` | slot 0 equals header domain; foreign slot origin must differ from serving domain; origin hashes unique across providers |
| `20..28` | `group_ceiling: SetRef` | serving-domain IdSet64 allowlist/ceiling; replaces `allowed_groups64_ceiling`; empty set valid |
| `28..30` | `allowed_perm_ceiling: u16` | reserved bits zero |
| `30..32` | `default_roles_count: u16` | count of u16 role IDs in arena slice |
| `32..36` | `default_roles_offset: u32` | `0` iff count is 0; otherwise arena offset `>= directory_block_len` |
| `36..40` | `max_crl_staleness_sec: u32` | preserved stale-CRL policy input |
| `40..48` | zero[8] | all zero |

Default-role slice length is `2 * default_roles_count`; role IDs are strictly increasing, unique, in `0..=0xFFFE`, and not the explicit anonymous role. Sort/uniqueness key is the tuple `(provider_slot)` (origin uniqueness checked separately).

### Section 1 — Group-to-role claim record (24 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..2` | `provider_slot: u16` | must exist in ProviderTable (slot 0 allowed for local group claims) |
| `2..4` | `role_id: u16` | valid role `0..=0xFFFE`, not the explicit anonymous role |
| `4..8` | zero[4] | all zero |
| `8..16` | `gid: u64` | serving-domain GID that must be present in the effective group set |
| `16..24` | `required: SetRef` | canonical serving-domain GID set; every member must also be present; `gid` must not occur in this set (one canonical representation of the conjunction) |

Sorted strictly ascending and unique by tuple `(provider_slot, gid, role_id)` (not a packed numeric key). Semantics: unless the principal has `HAS_DROP_ROLES`, claim grants `role_id` when `gid` is in the caller's effective serving group set and `required` is a subset of that set. Because the effective set already excludes groups outside the provider ceiling and principal projected allowlist, a claim can never escape either ceiling or activate from a numeric coincidence. Multiple roles for the same `gid` are distinct rows only when `role_id` differs.

### Section 2 — Scope record (24 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | `path_hash64: u64` | must equal canonical `Keyed_BLAKE3(key = domain_hash[16] \|\| "r9 rbac scope\0\0\0", msg = "r9 scope tpht" \|\| canon_path)[0..8]` little-endian |
| `8..10` | `parent_scope_id: u16` | index 0: 0; index > 0: `< scope_id`; root path is `/` |
| `10..12` | `scope_id: u16` | must equal record index, dense `0..scope_count-1` (max 65535 scopes) |
| `12` | `scope_mode: u8` | 0 `PosixGroupSet` (replaces `LegacyGroups64`; uses full-width effective serving `IdSet64` and full-width owner/group IDs), 1 `ExplicitAcl`, 2 `IntersectPosix9P`; other values invalid |
| `13` | `flags: u8` | must be 0 |
| `14..16` | `stateless_epoch: u16` | nonzero; scoped epoch for immutable stateless caps |
| `16..20` | `canon_path_offset: u32` | arena offset `>= directory_block_len` |
| `20..22` | `canon_path_len: u16` | nonzero; exact UTF-8 bytes; no NUL/trailing slash; must equal `normalize_scope_path` result |
| `22..24` | zero[2] | all zero |

Scope paths are globally unique and normalized; `scope_id == 0` is `/` with parent 0; no self-parent or cycles. Scope record order is dense by `scope_id`; parent always precedes child.

### Section 3 — Role-rule record (8 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..2` | `scope_id: u16` | valid existing scope index |
| `2..4` | `role_id: u16` | valid role `0..=0xFFFE`; may equal `anon_role_id` only for anonymous rules when `ANON_HAS_ROLE=1` |
| `4..6` | `allow: PermMask` | reserved bits zero |
| `6..8` | `guard_deny: PermMask` | reserved bits zero |

Sorted strictly ascending and unique by tuple `(scope_id, role_id)`; no packed `scope<<16 | role` numeric sort key. Non-anonymous rules must not use `anon_role_id`; no rule may use `0xFFFF`.

### Section 4 — Principal record (40 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..2` | `provider_slot: u16` | existing provider; slot 0 is local |
| `2..4` | `flags: u16` | only `0x0001 HAS_EXPLICIT_ROLES` (must equal `role_count != 0`) and `0x0002 HAS_DROP_ROLES`; other bits zero |
| `4..12` | `uid: u64` | origin-domain `Uid`, nonzero; for slot 0 this is the local Uid |
| `12..20` | `mapped_uid: u64` | serving-domain `Uid`, nonzero, explicit mapping; slot 0 must have `mapped_uid == uid` |
| `20..28` | `projected_groups: SetRef` | serving-domain IdSet64 allowlist, not a grant; empty set valid |
| `28..32` | `roles_byte_offset: u32` | `0` iff `role_count == 0 && override_count == 0`; else arena offset `>= directory_block_len` |
| `32..36` | `role_count: u32` | `<= 65535`; slice begins with this many u16 role IDs |
| `36..40` | `override_count: u32` | `<= scope_count`; followed immediately by this many 8-byte override records |

Sorted strictly ascending and unique by tuple `(provider_slot, uid)`. `mapped_uid` is unique across all principals; foreign `mapped_uid` must not equal any slot-0 `uid`; every `mapped_uid` must have a serving directory user row copied into the directory block. There is no transient/derived principal: a verified user absent from this table is denied. No `u32` UID, high-bit partition, packed sort key, or hash-derived mapping.

Role/override slice length is `role_count*2 + override_count*8`; role IDs are strictly increasing, unique, valid `0..=0xFFFE`, not the anonymous role; overrides follow sorted unique by scope:

`UserScopeOverride` (8 bytes): `0..2 scope_id:u16` (valid existing scope), `2..4 allow:u16`, `4..6 deny:u16` (reserved bits zero), `6..8 zero[2]`.

Flags: `HAS_DROP_ROLES` suppresses provider default roles and claim-mapped roles for that principal; explicit principal roles remain. `HAS_EXPLICIT_ROLES` pads no behavior; it records nonempty explicit roles. Compiler folds role DAG closure into these lists.

### Section 5 — Quota-profile record (24 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..8` | `sustained_bps: u64` | data-byte rate |
| `8..12` | `burst_bytes: u32` | burst allowance |
| `12..16` | `max_iops: u32` | metadata IOPS |
| `16..18` | `max_stateful_fids: u16` | concurrent stateful FID cap |
| `18` | `qos_class: u8` | `0..=3` (critical/member/federated/scavenger) |
| `19` | `flags: u8` | known bits `0x01 ELASTIC_BORROW`, `0x02 HARD_REJECT`, `0x04 DENY_BULK_ON_CONGESTION`; other bits zero |
| `20..24` | zero[4] | all zero |

Profile count is `2..=65535` (IDs `0..=count-1`; there is no `0xFFFF` invalid wire ID). Index 0 must be exactly unlimited (`u64::MAX`, `u32::MAX`, `u32::MAX`, `u16::MAX`, QoS 0, flags 0). Index 1 must be exactly default anonymous (`2,097,152`, `262,144`, `120`, `0`, QoS 3, flags `0x04`). Indices `2..` are valid, unique, and not equal to profile 0 or 1; equal profiles are interned by the compiler, not duplicated on wire. Effective profiles need not match an interned profile; represent this in memory as an optional/enum id + full profile, never as a `0xFFFF` sentinel.

### Section 6 — Quota-binding record (24 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0` | `kind: u8` | `0 RoleDefault`, `1 ProviderCeiling`, `2 ScopeGuardrail`, `3 PrincipalOverride`, `4 RoleScopeQuota`, `5 ScopeDefault` |
| `1` | `scope_present: u8` | 0 or 1; explicit replacement for `0xFFFF` wildcard sentinel |
| `2..4` | `scope_id: u16` | valid existing scope iff present, else 0 |
| `4..6` | `provider_slot: u16` | existing provider where kind requires it, else 0 |
| `6..8` | `role_id: u16` | valid role `0..=0xFFFE` where kind requires it, else 0 |
| `8..16` | `principal_uid: u64` | full-width origin Uid (nonzero) iff kind `PrincipalOverride`, else 0 |
| `16..18` | `quota_id: u16` | valid index `< quota_profile_count` |
| `18..24` | zero[6] | all zero |

Sorted strictly ascending and unique by selector tuple `(kind, scope_present, scope_id, provider_slot, role_id, principal_uid)`; two records with the same selector are rejected even if quota IDs differ. Shape rules:

- `RoleDefault`: scope absent/0, provider 0, role valid, uid 0.
- `ProviderCeiling`: scope absent/0, provider exists (slot 0 allowed), role 0, uid 0.
- `ScopeGuardrail` / `ScopeDefault`: scope present and exists, provider 0, role 0, uid 0.
- `RoleScopeQuota`: scope present and exists, provider 0, role valid, uid 0.
- `PrincipalOverride`: provider exists, `(provider_slot, principal_uid)` must match a PrincipalTable row (explicit origin key; local slot 0 uses full u64 Uid); scope either exact existing or absent wildcard; role 0. This is the full-width override identity key; no mapped-UID key, no `u32`, no sentinel.

### Section 7 — Projection record (18 bytes)

| Bytes | Field | Rule |
|---|---|---|
| `0..2` | `provider_slot: u16` | nonzero existing foreign provider; slot 0 forbidden |
| `2..10` | `origin_gid: u64` | origin-domain GID |
| `10..18` | `serving_gid: u64` | serving-domain GID (all values valid) |

Sorted strictly ascending and unique by tuple `(provider_slot, origin_gid)`. Two distinct source GIDs may map to the same serving GID; one source row cannot select multiple targets (duplicate tuple rejected). Foreign-only: equal numeric origin/serving GIDs have no implicit relation. No projection means the source GID contributes nothing to effective serving groups.

## 5. IndexArena and directory binding

IndexArena starts at `ARENA`. Its first object is the signed directory label block; all other arena objects start at or after its end. Offsets in records are absolute from arena byte 0. No padding is inserted anywhere.

### Directory label block

| Bytes from arena start | Field | Rule |
|---|---|---|
| `0..8` | magic | exact `R9GROUP\0` |
| `8..12` | `group_label_count: u32` | must equal verified directory `groups().len()` |
| `12..16` | `user_label_count: u32` | must equal header `principal_count` |
| `16..24` | `directory_sequence: u64` | nonzero; must equal verified directory sequence |
| `24..56` | `directory_digest: [u8;32]` | must equal verified directory body digest |
| `56..` | user labels | exactly `user_label_count` entries in PrincipalTable row order: `len:u8` (1..27) + `name` bytes; valid Plan 9 name; must equal verified `directory.user_name(mapped_uid)` |
| next | group labels | exactly `group_label_count` entries in strictly increasing GID order: `gid:u64` + `len:u8` (1..27) + `name` bytes; exact equality to verified `directory.groups()` order/names |

The copied user and group names are globally unique as required by the canonical `R9US` directory. Extra directory users do not acquire mappings. No copied name is authority for membership; labels are signed names for numeric GIDs only. The block length `directory_block_len` includes all labels and ends immediately before the first referenced object. Every reference offset must be `>= directory_block_len`; pointers into the block are rejected. A missing/mismatched sequence, digest, count, name, or order rejects the policy even if signatures are valid.

### Referenced objects and canonical writer order

Decoder accepts valid shared references (same arena slice referenced repeatedly), charging every occurrence; it does not require physically unique objects. To make signed bytes deterministic, the canonical encoder emits objects in this order with no padding:

1. directory block (prefix and labels above);
2. provider default-role arrays in ProviderTable order (empty arrays use offset 0 and consume no bytes);
3. provider `group_ceiling` set frames in ProviderTable order, deduplicating byte-identical canonical set frames by first use;
4. claim `required` set frames in ClaimTable order, same dedup;
5. scope `canon_path` bytes in ScopeTrieTable order;
6. principal role/override slices in PrincipalTable order (roles u16 list then override records; if both counts zero offset 0, no bytes);
7. principal `projected_groups` set frames in PrincipalTable order, same dedup.

Arena end equals the last emitted byte (no trailing alignment padding). Empty sets are present 32-byte canonical set frames and are referenced normally, never omitted.

### Group names, directory import, and resolution

- The verified serving-domain `/n/dom/<dom>/users` (`R9US` snapshot) is the sole source of user and group names. The policy binds its exact sequence, body digest, mapped-user labels, and complete sorted group label list.
- Compiler group tokens in Nix/CLI (`roles.<role>.groups`, `groupCeiling`, principal projection config) are either canonical unsigned decimal GID tokens or exact labels from `directory.groups()`. A nonnumeric token such as `import` resolves to the GID of the directory row `g<gid>:import:...`; if no group row named `import` exists, compilation fails. A user row named `import` never resolves as a group; there is no decimal-name fallback, shift, or bitset. Resolved GIDs are emitted; labels remain signed directory labels.
- Runtime `group_id(domain, name)` uses only embedded signed labels for the policy domain; `allows_named(domain, name)` is true only when the exact numeric GID for that label is in the effective serving `IdSet64`; `allows_import(serving_domain)` checks that exact serving GID. No name string grants access.
- Resolution for a verified `Principal::User(origin_domain, uid)` with credential granted group set `Gcred` in origin domain: find exactly one provider record matching origin domain hash (slot 0 iff origin == serving domain; otherwise foreign); require provider enabled and origin admissible; find PrincipalTable row by tuple `(slot, uid)` — missing row is denied. `allowed = provider.group_ceiling ∩ principal.projected_groups`. Local slot 0: effective serving groups `= Gcred ∩ allowed`. Foreign slot: effective serving groups `= { serving_gid | ∃ projection(slot, origin_gid, serving_gid), origin_gid ∈ Gcred, serving_gid ∈ allowed }`, sorted/deduped into canonical IdSet64. No numeric coincidence, first-UID lookup, derived local UID, or implicit projection. Provider ceiling and projected allowlist are limits, never grants. Effective groups are never shared by digest alone; a receiver reconstructs the canonical frame.
- Directory label block counts toward image/arena budgets; if a valid directory snapshot would make labels overflow `MAX_ARENA_BYTES`/`MAX_IMAGE_BYTES`, compile/verify rejects it before allocation. It never truncates labels or shrinks a set.

## 6. Budgets and decode checks

| Limit | Value |
|---|---:|
| `MAX_IMAGE_BYTES` (entire signed image) | **1,048,576** (1 MiB; matches live loader ceiling) |
| `RBAC_HEADER_LEN` | **208** |
| `MAX_ARENA_BYTES` | **786,432** (768 KiB) |
| `MAX_REFERENCED_BYTES` (cumulative arena slice bytes per occurrence) | **2,097,152** (2 MiB) |
| Per-set `GROUP_LIMITS` (identity contract) | bytes 65,536; buckets 2,048; containers 4,096; members 1,048,576; charge 720,896 (704 KiB) |
| Cumulative set budget across every SetRef occurrence | bytes 1,048,576; buckets 32,768; containers 65,536; members 16,777,216; charge 11,534,336 (16 per-set units) |
| `MAX_QUOTA_PROFILES` | 65,535 (IDs `0..=65534`; no invalid wire ID) |

Every slice lookup charges its exact byte length to `MAX_REFERENCED_BYTES` on every occurrence: provider default-role slice, scope path, principal role/override blob, and every `SetRef` frame. Every `SetRef` decode additionally charges all five per-set limits into the cumulative set budget, whether or not the frame repeats; even an empty 32-byte frame costs 32 bytes. Shared frames therefore amortize arena storage but never decode work. Set frame length must equal its header and fit in the referenced slice; bounds/limits/frame canonicality checks run before allocating container storage. Directory block bytes count once against arena/image. Record counts are bounded by `floor(MAX_IMAGE_BYTES / record_width)` and the exact total-length check against actual input before `try_reserve`; never allocate from an untrusted count alone. Checked arithmetic applies to every count product, offset addition, and slice end. No large variable buffer on a kernel stack.

## 7. Preserved evaluator semantics

The merged evaluator is the union of the old role/scope/quota semantics with canonical set membership; none of these may be simplified:

1. **Role DAG**: compile-time Kahn/topological closure; reject unknown parents, cycles, and excess roles; fold role inheritance and scope inheritance into precomputed `(scope, role)` rules and closed principal/provider/claim role lists. Runtime performs no recursive role walk. Role grant = union of active role allows; narrowing removes inherited bits (`allow = ((parent_role_allow | inherited_path_allow) - narrow) | grant`); guardrails union (`guard = parent_guard | inherited_guard | guard_deny`); `replaceParentScope` starts inherited path allow empty while retaining inherited path guard. Compile-time scope/trie parent order rejects self-parent/cycles/unnormalized paths; walking inherits parent scope unless a narrower canonical child matches; `/..` follows parent scope.
2. **Permission precedence**: `role_net = union(role allows) - union(role guard_deny)`; `net = ((role_net | user_allow) - user_deny) ∩ provider.allowed_perm_ceiling`. Direct allow can restore a guardrail-denied bit; direct deny wins over role and direct allow; provider permission ceiling is always final; disabled provider has empty permission ceiling and no default/claim roles; anonymous uses header ceiling and explicit anon role. Provider `group_ceiling` and principal `projected_groups` limit group membership separately and cannot substitute for permission rules.
3. **Claims/defaults**: provider defaults and group claims are skipped when `HAS_DROP_ROLES`; explicit principal roles union normally. Claim condition uses effective serving sets and `required:SetRef` conjunction as specified; no bitmask claim survives.
4. **Scope modes**: `PosixGroupSet` performs classic owner/group/other checks with full-width UID/GID and effective serving `IdSet64` membership (no 64-bit group mask); `ExplicitAcl` is authoritative RBAC; `IntersectPosix9P` intersects explicit RBAC with posix mode result. All three still subject to provider permission ceiling. Fossil walk requires `WALK` at every scope along the path plus requested mask at target.
5. **Quota lattice**: profiles use component-wise join (max rates/burst/IOPS/FIDs, min QoS, flags OR) for role union and meet (min rates/counts, max QoS, `ELASTIC_BORROW` = both sides, strict flags OR, known mask) for narrowing/ceilings. Evaluation order is fixed: each active role's `RoleDefault` (or unlimited), meet matching `RoleScopeQuota` along scope ancestry for that role, join roles; `ScopeDefault` at the queried scope is base when no role quota exists and otherwise meets into it; `PrincipalOverride` (exact scope preferred over absent-scope wildcard) **replaces** the derived quota; every ancestor `ScopeGuardrail` in the scope chain then meets; `ProviderCeiling` for the context provider then meets; explicit anonymous context meets `QuotaProfile::default_anon()` last. Effective permission returns mask + quota together; only default unlimited/anon profiles still emit a canonical signed policy image (never a legacy/v1 image).
6. **Full-width policy identity/sequence**: policy sequence is `u64` from header through `DecodedPolicy`, swap floors, open handles, deferred requests, quota metadata, Nix/JSON decimal strings; never cast to/from `u32`; comparisons remain correct at `u32::MAX`, `2^32`, `2^53+1`, and `u64::MAX`. Stale sequence is rejected; same-sequence reload may advance a local generation but never resets state.
7. **Epochs/leases/open handles**: open handles retain `(scope_id:u16, open_req_perms:PermMask, validated_policy_seq:u64, quota identity)`; on policy advance re-evaluate mask and quota, return Current/Revalidated/Denied, revoke or revalidate rather than silently accepting a truncated sequence. Lease audit holders carry `(client_id:u64, provider_slot:u16, uid:Uid, LeaseMode)` full width; only holders whose required bits were lost are revoked; unaffected siblings remain. Stateless cap checks require exact verified domain/scope and `stateless_epoch` equality (no `authority_id & 0xFFFF` collapse). Compiler bumps scope epoch and descendants when READ is narrowed (principal, anonymous, transient provider probes, raw rule). Policy swaps cancel deferred ops exactly once, re-evaluate stream credit, and fence live fids.
8. **Quota enforcement/debt**: debt is keyed by verified owner identity `(kind, provider_slot, full u64 uid)` — never by quota profile ID, never packed/truncated — so profile/path/binding/policy changes preserve debt. Anonymous traffic is one aggregate parent with at most 32 bounded fairness child buckets; system pool is separate and explicit. Rate changes call `rebase_debt` preserving outstanding time debt rather than resetting; commit/rollback/cancel and short-read refund are exact-once; stateful FID tokens obey owner and anonymous-parent accounting; deferred paced operations stay bounded (64) and expire/cancel exactly once. `VerifiedIdentity` uses explicit kinds and full `u64` UIDs/mapped UIDs, not `u32::MAX`/high-bit sentinels or claim masks.

## 8. Required old-format rejection tests

Production decoders must not contain old constants or fallback paths. Negative tests may define old constants locally. Tests must prove fail-closed refusal, not merely a different error text:

1. **`R9RBAC01`**: valid old 160-byte header magic `R9RBAC01`/version 1, old label/body digest, old 24-byte principal and 16-byte claim/quota layouts -> canonical decoder rejects (magic/unsupported); also test canonical magic with nonzero `8..10` version values 1/2 and nonzero flags/reserved bytes.
2. **Quota-bearing `R9RBAC02`**: old 160-byte header + `R9QE0001` extension, old body label `r9 rbac body v1` and old signature label `r9 rbac hdr sig` -> reject magic/extension; canonical magic with `R9QE0001` at any body position -> reject section/quota record.
3. **Membership `R9RBAC02`**: old 192-byte header + raw unkeyed body digest + old `r9 rbac hdr sig v2\0` + `R9GROUP1` prefix + old 40-byte principal/24-byte claim -> reject magic; canonical magic with `R9GROUP1`, old signature label, old raw digest, or missing directory block -> reject directory/signature/digest.
4. **Old labels/path hash**: re-sign canonical body with old signature labels, compute body hash with `r9 rbac body v1` or raw BLAKE3, or retain old `r9 rbac scope v1` path hashes -> reject signature/body/path-hash mismatch.
5. **Old narrow/mask records**: 24-byte principal, 16-byte claim, 16-byte quota binding, `u32` UIDs, `u32::MAX`/`u64::MAX` anonymous or high-bit federated sentinels, 64-bit provider/principal masks, `required_mask` claims, old packed sort keys -> reject reserved/bounds/record/SetRef errors. Test tuple ordering across `slot`/`uid` values that would collide under `slot<<32|uid`.
6. **Directory/import**: wrong domain/issuer/KID pin, unverified directory, stale sequence, wrong digest, missing/extra/reordered labels, relabeled group, user row named `import` without group row, duplicate names, and `import` resolved to the wrong GID -> reject. Verify valid `import` resolves to exact full-width GID (example `4294967297`) and only that GID grants import.
7. **Budgets/canonicality**: zero-length SetRef; offset inside directory prefix; truncated/oversized set; noncanonical set frame; repeated SetRef charged once per use with one-below-budget failure; image 1 byte over 1 MiB; arena 1 byte over 768 KiB; referenced bytes 1 over 2 MiB; cumulative set budget one below; unsorted/duplicate providers, claims, scopes, rules, principals, projections, profiles, bindings; invalid scope modes; self-parent/cycle/unnormalized paths; reserved bits/flags/nonzero zeros; missing principal mapping; principal override not in PrincipalTable; quota profile 0/1 mutation or duplicate user profile.
8. **Consumer regressions**: `fossilsrv`/`port::mesh` live loader rejects old images; `fossil`, `exportfs`, `chat-rs`, `upas`, `perm-suites`, `domctl`, `r9-nixcfg`, and `nixcfg-parity` use canonical fixtures only; default-only quota configuration emits `R9RBAC\0\0`; old Nix keys (`groups64`, `allowedGroups64Ceiling`, hex `claimRoleMap`, numeric `policySeq`) are rejected by the canonical compiler/schema.
