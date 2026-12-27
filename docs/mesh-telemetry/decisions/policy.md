# M0.2 Frozen Policy Contract — Versioned RBAC Quota Envelope

Status: frozen M0 contract. Owner approval for the new versioned format and the
`port/src` integration direction is treated as a stop condition before landing
the production policy codec; this document fixes the exact format so that
review is a binary decision rather than an open design.

## 1. Compatibility and envelope

- `R9RBAC01` version 1 remains byte-for-byte decodable with its existing
  semantics. It carries no quota fields; evaluators treat every v1 result as
  `QuotaProfileId(QUOTA_UNLIMITED_ID)`.
- The quota policy format is a new signed envelope with magic `R9RBAC02` and
  version `2`. It reuses the existing 160-byte header layout, signature domain
  (`"r9 rbac hdr sig"` over bytes `0..96`), body digest domain (`"r9 rbac body
  v1"` over bytes `160..`), table ordering, and canonical rules.
- Section 5 (the IndexArena, section key `0x05`) is occupied and is not reused.
  New quota sections are numbered 6 and 7 and live between Section 4
  (`PrincipalTable`) and Section 5 (the IndexArena):

```text
SignedRbacHeader (160B, version=2)
Section 0 ProviderTable      (N_prov  x 48B)
Section 1 ClaimMapTable      (N_claim x 16B)
Section 2 ScopeTrieTable     (N_scope x 24B)
Section 3 ScopeRoleMatrix    (N_rule  x  8B)
Section 4 PrincipalTable     (N_prin  x 24B)
Section 6 QuotaProfileTable  (N_quota x 24B)      -- new
Section 7 QuotaBindingTable  (N_bind  x 16B)      -- new
Section 5 IndexArena         (arena_byte_len bytes)
```

The v2 body begins with the unchanged five tables. Immediately after Section 4
is a fixed 32-byte `QuotaExtensionHeader`:

| Offset | Field | Type | Rule |
|---|---|---|---|
| `0..8` | `ext_magic` | `[u8; 8]` | `*b"R9QE0001"` |
| `8..12` | `profile_count` | `u32 LE` | `0..=65535`, must equal decoded profile count |
| `12..16` | `binding_count` | `u32 LE` | checked against body bounds |
| `16..20` | `profile_bytes` | `u32 LE` | must equal `profile_count * 24` |
| `20..24` | `binding_bytes` | `u32 LE` | must equal `binding_count * 16` |
| `24..32` | `reserved` | `[u8; 8]` | must be zero |

Total v2 length is exact:
`160 + s0 + s1 + s2 + s3 + s4 + 32 + profile_bytes + binding_bytes + arena_byte_len`.
Any truncation, trailing byte, non-zero reserved byte, count/size mismatch, or
out-of-order table entry is rejected.

## 2. QuotaProfileId and 24-byte profile records

- `QuotaProfileId(u16)`: `0` = `QUOTA_UNLIMITED_ID`, `1` =
  `QUOTA_DEFAULT_ANON_ID`; `2..=0xFFFE` are user-defined interned profiles;
  `0xFFFF` is reserved/invalid on the wire.
- IDs `0` and `1` are mandatory, canonical, and may not be redefined:
  - ID 0 (`UNLIMITED`): `sustained_bps = u64::MAX`, `burst_bytes = u32::MAX`,
    `max_iops = u32::MAX`, `max_stateful_fids = u16::MAX`, `qos_class = 0`,
    `flags = 0`.
  - ID 1 (`DEFAULT_ANON`): `sustained_bps = 2_097_152`, `burst_bytes =
    262_144`, `max_iops = 120`, `max_stateful_fids = 0`, `qos_class = 3`,
    `flags = 0x04` (`DENY_BULK_ON_CONGESTION`).
- Wire `u64::MAX`/`u32::MAX` rate/burst values denote the protocol unlimited
  sentinel only in the canonical ID 0 profile; runtime conversion clamps burst
  advertising to the 30-bit `EXT_STREAM_PRIO` wire ceiling
  (`(1 << 30) - 1`). A zero rate or zero burst is a real denial/no-credit
  policy, never an implicit page-sized allowance.

Record layout (little-endian, no host struct casts):

| Offset | Field | Type | Validation |
|---|---|---|---|
| `0..8` | `sustained_bps` | `u64 LE` | any value; `0` denies data I/O |
| `8..12` | `burst_bytes` | `u32 LE` | any value; `0` denies data I/O |
| `12..16` | `max_iops` | `u32 LE` | any value; `0` denies metadata I/O |
| `16..18` | `max_stateful_fids` | `u16 LE` | `0` forces stateless/immutable access |
| `18` | `qos_class` | `u8` | `0..=3` (`Critical`, `MemberInteractive`, `FederatedStandard`, `ScavengerAnon`) |
| `19` | `flags` | `u8` | bit 0 `ELASTIC_BORROW`, bit 1 `HARD_REJECT`, bit 2 `DENY_BULK_ON_CONGESTION`; bits 3..7 must be 0 |
| `20..24` | `reserved` | `[u8; 4]` | must be zero |

Profiles are sorted ascending by ID with no duplicates. Canonical serialization
deduplicates structurally equal profiles deterministically before assigning IDs.

## 3. 16-byte QuotaBinding records and five-tier evaluation

`QuotaBindingRecord`:

| Offset | Field | Type | Meaning |
|---|---|---|---|
| `0` | `kind` | `u8` | `0` RoleDefault, `1` ProviderCeiling, `2` ScopeGuardrail, `3` PrincipalOverride, `4` RoleScopeQuota, `5` ScopeDefault |
| `1` | `flags` | `u8` | must be `0` |
| `2..4` | `scope_id` | `u16 LE` | `0xFFFF` = all scopes where applicable; otherwise valid `ScopeId` |
| `4..6` | `provider_slot` | `u16 LE` | provider key for kinds 1/3, else 0 |
| `6..8` | `subject_id` | `u16 LE` | role key for kinds 0/4, else 0 (`provider_slot` and `subject_id` are mutually exclusive by kind) |
| `8..12` | `principal_uid` | `u32 LE` | principal key for kind 3, else 0 |
| `12..14` | `quota_id` | `u16 LE` | must reference a decoded profile |
| `14..16` | `reserved` | `u16 LE` | must be zero |

Bindings are sorted by `(kind, scope_id, provider_slot, subject_id,
principal_uid, quota_id)` with no duplicate keys. All key fields must be
canonical (zero unless meaningful for the kind; valid scope/provider/role IDs
where referenced). Absence of a binding means profile ID 0 for roles/scopes and
ID 1 for anonymous.

Evaluation result:

```rust
pub struct EffectivePermission {
    pub perm_mask: PermMask,
    pub quota_id: QuotaProfileId,
}
```

Quantitative lattice (more permissive = larger limits, smaller `qos_class`):

- `join(a, b)`: `max` sustained/burst/iops/fids, `min` qos_class, flags OR
  (`ELASTIC_BORROW` participates in OR; strict flags union).
- `meet(a, b)`: `min` limits, `max` qos_class, `ELASTIC_BORROW` AND, strict
  flags (`HARD_REJECT | DENY_BULK_ON_CONGESTION`) OR.

Evaluation order:

1. For every active role, start from its RoleDefault and meet each matching
   RoleScopeQuota for the resolved scope and ancestors; union permissions and
   join role quotas across active roles.
2. Meet permissions with every ancestor `ScopeGuardrail`; if a ScopeDefault
   exists for the resolved scope, use it as the scope base when no role quota is
   present, otherwise meet it. Meet all matching ScopeGuardrail quotas.
3. Apply direct principal permission override (`allow` then `deny`) and matching
   PrincipalOverride quota (exact scope overrides wildcard; direct override
   replaces Tier 1-3 derived quota).
4. Meet the scope guardrail quotas again and meet the provider ceiling
   (`ProviderCeiling` for the resolved provider), plus the anonymous ceiling
   (DEFAULT_ANON profile) for real anonymous principals. Provider/anonymous
   ceilings are non-overridable.
5. Apply the unchanged allow/guard intersection rules to permissions
   (`UserDeny` before `UserAllow`, role `guard_deny`, provider `allowed_mask`).

No quota/path/profile change resets runtime meter debt; evaluation only supplies
the new policy generation and quota ID.

## 4. Full-u64 policy generation fencing

- `policy_seq` is `u64` everywhere internally: decoded header,
  `ResolvedPrincipalCtx.validated_policy_seq`, `HandlePermit.validated_policy_seq`,
  `FidMeta`/`FidAction`, lease validation metadata, cached metadata, and
  invalidation comparisons.
- Fast-path checks compare the full `u64`; there is no `as u32` truncation and
  no acceptance of a stale generation that aliases across `u32::MAX`.
- `StatefulHandle` remains exactly 8 bytes on the wire. Quota ID, scope, and
  policy generation live server-side (slab metadata), never in the wire handle.
- Migration: existing v1 servers/decoders keep their wire compatibility but
  new server metadata stores `u64`. Older low-32-bit behavior is superseded; no
  new code may compare only the low 32 bits.
- R9MS v1 `policy_seq` is a `u32` field: encoding from `u64` is checked and
  returns `PolicySeqOverflow` when the value exceeds `u32::MAX`; it never
  truncates silently. The coherent feedback record (Section 5.2 of telemetry
  decisions) carries the full `u64` generation.
- Boundary tests must cover `u32::MAX`, `2^32`, `u64::MAX`, and stale
  generations that differ only above bit 31.

## 5. Canonical `mesh.rbac` configuration and quantity parser

- `mesh.rbac` owns `policySeq`, `quotaProfiles`, `roles.<r>.quota`,
  `scopes.<s>.guardrailQuota`, `scopes.<s>.roleQuotas.<r>`,
  `federation.providers.<p>.ceilingQuota`, and per-principal quota overrides.
  Existing permission/role/scope fields are preserved.
- A single overflow-checked quantity parser is shared by `r9-nixcfg` and
  `domctl`: unsigned decimal digits followed by an optional binary suffix
  `K`, `M`, `G`, `T`, `KiB`, `MiB`, `GiB`, `TiB` (case-sensitive, 1K = 1024,
  1M = 1024^2, `KiB` aliases `K`, etc.). Empty strings, signs, whitespace,
  decimal fractions, unknown suffixes, and values exceeding `u64::MAX` are
  rejected with a deterministic error. `qosClass` accepts symbolic
  `critical|member|federated|scavenger` or `0..=3`; flags map canonically to
  the three frozen bits.
- `domctl` CST mutation retains comments/formatting, compiles the same
  topological quota fold, signs v2 policy (`policy_seq + 1`), and `explain`
  prints effective permissions, profile, QoS, flags, provider clamp, guardrail
  clamp, and the full `u64` policy sequence.

## 6. Gate

- Existing v1 signed policies decode unchanged.
- New v2 golden vectors round-trip byte-for-byte; malformed section counts,
  reserved bytes, duplicate/unsorted records, invalid flags, occupied `0x05`
  reuse, and stale `policy_seq` are rejected.
- Lattice differential tests cover join/meet/provider ceiling/anonymous parent
  and full-u64 fencing across `u32::MAX` and `2^32`.
- Owner approval is required before production format/port code lands.
