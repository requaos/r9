# Plan r9 Sovereign RBAC, Stacked Role Inheritance & Fine-Grained ACL Specification

```text
Network Working Group                                     Plan r9 Architecture Group
Specification: R9-RBAC-01                                                J. Doe, Ed.
Document Path: docs/r9-rbac-stacked-acl-spec.md
Category: Authorization & Namespace Policy                           Plan r9 Systems
Integrates: RFC 9200 (9P2000.aead), R9-ROADS-01, r9-nixcfg            December 2026
```

> **Codebase Alignment Note (2026-12-11):** `domctl` lives at `sys/src/libstd_r9/examples/domctl/`, `r9-nixcfg` lives at `sys/src/lib/r9-nixcfg/` (already in tree), and `port/src/exportfs.rs` is already landed (`06-06`). Companion specs: `docs/r9-domctl-rbac-design.md` (`R9-DOMCTL-RBAC-01`), `docs/r9-roads-federated-identity-spec.md` (`R9-ROADS-01`), and `docs/r9-roadssrv-daemon-design.md` (`R9-ROADSSRV-01`). `r9-rbac` and `domctl rbac` can be implemented in parallel with Phases 7–12, with Fossil/VFS storage enforcement wiring in at Phase 13 (`PERM-*`).

## Abstract

This specification defines the **Role-Based Access Control (RBAC)** and **Fine-Grained Stacked Access Control List (ACL)** subsystem for the **Plan r9** distributed operating system. While Plan r9 authenticates cryptographic identity using 152-byte Ed25519-signed `MeshCert` credentials (`Noise_IKpsk2`) and enforces wire-speed per-transaction authorization via 32-byte `EXT_CAP_TOKEN` grants, coupling day-to-day group memberships and subtree permissions strictly to static certificates or 64-bit legacy bitmasks forces certificate re-issuance and `revoked.roar` churn on routine team reorganizations.

`R9-RBAC-01` cleanly decouples **cryptographic identity** (`MeshCert` + `roads` federation claims) from **dynamic domain authorization** (`/n/dom/<dom>/rbac.policy`). It introduces:
1. **A Signed, `QTLEASED` Binary Policy Artifact (`/n/dom/<dom>/rbac.policy`):** Compiled deterministically from `/cfg/r9/rbac.nix`, signed by the Domain Authority (`da01`), and distributed coherently across `exportfs`, `fossil`, `venti`, and `cpusrv` nodes via `9P2000.aead` `Leased` (`0x40`) cache contracts.
2. **Unbounded 16-Bit Roles (`RoleId`), 16-Bit Action Masks (`PermMask`), and `TPHT` Path Scopes (`ScopeId`):** Breaking the 64-group and 3-bit `rwx` ceiling without modifying a single byte of the `9P2000.aead` wire header, while projecting backwards-compatible 64-bit `groups_mask` bits for classic `chmod`/`chgrp` and `MeshBeaconV1` discovery filters.
3. **Compile-Time Stacked Inheritance DAG Folding (`#![forbid(unsafe_code)]`):** Allowing roles to inherit and refine parent roles (`grant` / `narrow`), compose with non-overridable guardrail roles (`guardrailDeny`), and yield to surgical per-user overrides (`UserAllow` / `UserDeny`)—all bounded by cryptographic provider/sub-authority trust ceilings (`Ceiling(u)`).
4. **Zero-Reconnect Live Demotion & Cache Fencing:** Enforcing instant permission expansion or demotion across all three administrative mutation paths—(a) direct user edits, (b) role/ACL mutations, and (c) role membership add/drop—across already-open `StatefulHandle` slab slots, client `QTLEASED` page caches, and volume/scope-epoch `StatelessCap` tokens.
5. **Comment-Preserving `domctl rbac` CLI Surgery:** Mutating `/cfg/r9/rbac.nix` losslessly via `rnix` / `rowan` Concrete Syntax Trees (CST) while compiling and publishing live `rbac.policy` updates in a single atomic command.

---

## 1. Architectural Motivation & Core Invariants

In the baseline Plan r9 permission suite (`Test 1.2: Dynamic Group Provisioning`), granting a newly created pairwise group (`pair_lm`) to `larry` (`uid=1001`) and `moe` (`uid=1003`) required minting new `MeshCert` serials (`201`, `203`), revoking their prior serials (`101`, `103`) in `/n/dom/lab.r9/revoked.roar`, and reloading `/mnt/factotum/ctl` on client nodes. Furthermore, federating external identities via **`roads`** (`R9-ROADS-01`) requires sovereign domain administrators to map external `roads` principals and claims into finely scoped local permissions without trusting external group bits or risking UID collisions.

The Plan r9 RBAC architecture satisfies seven strict engineering invariants:

1. **Zero Wire-Protocol Diff (`RFC 9200` Compliant):** `AeadHeader` (28B), `StatefulHandle` (8B), `StatelessCap` (36B), `EXT_CAP_TOKEN` (32B), `Msg1` (296B), and `Msg2` (112B) remain byte-identical.
2. **Zero Certificate Churn on Policy Mutation:** Adding/dropping a user from a role, modifying a role's inherited ACLs, or applying a direct per-user allow/deny override **NEVER** requires re-issuing a `MeshCert` or inserting serials into `revoked.roar`. `revoked.roar` is reserved strictly for compromised keys and terminated identities.
3. **Compile-Time DAG Flattening, $\mathcal{O}(k)$ Lock-Free Evaluation:** Role inheritance graphs (`includes`) and nested path hierarchies are cycle-checked and transitively folded at policy compile time (`r9-nixcfg` / `domctl`). Runtime evaluation performs zero graph recursion and zero heap allocation on the 9P I/O path.
4. **Sovereign Cryptographic Ceilings (`Ceiling(u)`):** Neither a stacked role nor a direct `UserAllow` override can grant permissions exceeding a federated `roads` provider's `allowed_perm_ceiling` / `allowed_groups64_ceiling` or a `CertFlags::AUTHORITY` (`0x04`) sub-issuer's delegated bitmask.
5. **Dual-Layer Compatibility (Legacy 64-Bit + Fine-Grained 16-Bit ACLs):** Every `RoleId` (`u16`) optionally projects onto one or more bits of the 64-bit `groups_mask` (`dev = 0x0001`, `stooges = 0x0002`, `audit = 0x0008`, etc.), preserving standard Plan 9 inode `chmod`/`chgrp` semantics when no explicit `ScopeId` ACL rule targets a subtree.
6. **Instant Demotion Across Open Handles & Leases:** Advancing `policy_seq` re-validates open `StatefulHandle` slots on their next wire transaction, emits targeted `Tlease_revoke` (`134`) callbacks to purge unauthorized `QTLEASED` client pages, and rotates per-scope `StatelessCap` epochs when `Immutable` (`0x20`) read access is withdrawn.
7. **`#![forbid(unsafe_code)]` Purity:** Both the `r9-rbac` `#![no_std]` kernel/server evaluator (`port/` & `sys/src/lib/r9-rbac/`) and the userspace DAG compiler (`r9-nixcfg` / `domctl`) forbid `unsafe` code and raw pointer casts, decoding binary tables exclusively via bounds-checked little-endian slices.

---

## 2. Authorization Algebra & Stacked Precedence Model

### 2.1 The 16-Bit Fine-Grained Permission Mask (`PermMask`)

Rather than overloading 3-bit POSIX/Plan 9 `rwx` flags, RBAC rules govern a 16-bit `PermMask` aligned directly to `9P2000.aead` opcodes, cache volatility contracts, and synthetic hardware queues:

| Bit | Constant | Hex Mask | Governed `9P2000.aead` Operations & Protocol Mechanics |
| :--- | :--- | :--- | :--- |
| `0` | `WALK` | `0x0001` | `Twalk` traversal into directory/service; returns `Eperm` with zero QID/metadata leakage when unset |
| `1` | `READ` | `0x0002` | `Topen(OREAD)`, `Tread` payload reads, directory listing reads |
| `2` | `WRITE` | `0x0004` | `Topen(OWRITE\|ORDWR\|OTRUNC)`, arbitrary-offset `Twrite` mutation |
| `3` | `APPEND` | `0x0008` | Append-only `Twrite` on `QTAPPEND` logs, `chat-rs` rooms, and dropboxes without history overwrite |
| `4` | `CREATE` | `0x0010` | `Tcreate` of new files or subdirectories inside a directory scope |
| `5` | `REMOVE` | `0x0020` | `Tremove` unlinking entries from a directory scope |
| `6` | `STAT` | `0x0040` | `Tstat` metadata inspection (`Dir` attributes, length, mtime, owner/group) |
| `7` | `WSTAT` | `0x0080` | `Twstat` attribute mutation (`chmod`, `chgrp`, rename, length truncate) |
| `8` | `EXEC` | `0x0100` | `Topen(OEXEC)` binary image paging (`SG_TEXT`) and `#G` / `cpusrv` job execution |
| `9` | `LEASE_READ` | `0x0200` | Eligibility to hold `EXT_QID_VOLATILITY` `SharedRead` (`1`) cache leases (`QTLEASED`) |
| `10` | `LEASE_WRITE` | `0x0400` | Eligibility to hold `ExclusiveWrite` (`2`) dirty write-back leases (`QTLEASED`) |
| `11` | `STREAM` | `0x0800` | High-credit `Tstream`/`Rstream` (`132`/`133`) bulk window allocation on `MeshLane::BulkPage` |
| `12` | `DELEGATE` | `0x1000` | Subtree administrative delegation (permitted to run `domctl rbac` scoped to this subtree) |
| `13..15` | *(Reserved)* | `0xE000` | Must be zero (`0`) in v1 policies; rejected fail-closed if set |

### 2.2 Stacked Role Inheritance Fold (Compile-Time DAG Closure)

Roles form a finite Directed Acyclic Graph $G = (V, E)$ where an edge $p \to r$ indicates that child role $r$ `includes` parent role $p$ (e.g., `verified_visitor` $\to$ `eng` $\to$ `silicon_eng` $\to$ `tapeout_lead`). Cycles in $G$ are rejected at compile time with `RbacCompileError::CyclicRoleDependency`.

Along any topological ordering of $G$, each role $r$ may declare for a target `ScopeId` $s$:
* $\mathtt{Grant}_r(s) \subseteq \mathtt{PermMask}$: Capabilities added by role $r$.
* $\mathtt{Narrow}_r(s) \subseteq \mathtt{PermMask}$: Inherited parent capabilities intentionally stripped/refined by child role $r$ along that lineage.
* $\mathtt{GuardDeny}_r(s) \subseteq \mathtt{PermMask}$: Non-overridable restriction bits (used for freeze holds, compliance lockouts, or sandboxed roles) that propagate across all roles held by a user.

During compilation, `r9-nixcfg` folds the ancestor closure for every `(role, scope)` pair:

$$\mathtt{RoleAllow}_r(s) = \left(\bigcup_{p \in \mathrm{Parents}(r)} \mathtt{RoleAllow}_p(s) \;\setminus\; \mathtt{Narrow}_r(s)\right) \cup \mathtt{Grant}_r(s)$$

$$\mathtt{RoleGuard}_r(s) = \left(\bigcup_{p \in \mathrm{Parents}(r)} \mathtt{RoleGuard}_p(s)\right) \cup \mathtt{GuardDeny}_r(s)$$

### 2.3 Nested Path Scope Inheritance (`ScopeId` Tree Fold)

Protected namespace paths (e.g., `/n/fossil`, `/n/fossil/jv-tapeout`, `/n/fossil/jv-tapeout/release-signoff`) and synthetic service URIs (`svc://gpu:compute`, `svc://venti:archive`) form a prefix tree of dense 16-bit `ScopeId` values (`0` = root default scope).

For each role $r$ and child path scope $s$ with nearest ancestor scope $\mathrm{parent}(s)$:
* If role $r$ has `inherit_parent_scope = true` (the default) on $s$, $\mathtt{Grant}_r(s)$ composes over $r$'s effective permissions at $\mathrm{parent}(s)$; setting `replace_parent_scope = true` starts $s$ from an empty mask (`0x0000`) for private enclave subdirectories.
* Any ancestor $\mathtt{RoleGuard}_r(\mathrm{parent}(s))$ marked `inheritable = true` (default) automatically unions into $\mathtt{RoleGuard}_r(s)$ so locking `/n/fossil/jv-tapeout` under `freeze_hold` cannot be bypassed by walking a deeper child `ScopeId`.

### 2.4 Effective Principal Resolution & Precedence Stack

For an authenticated session $u = (\mathtt{provider\_slot}, \mathtt{principal\_uid}, \mathtt{cert\_claims})$, the active role set $\mathcal{R}(u)$ is the transitive closure of:

$$\mathcal{R}_0(u) = \mathrm{ProviderDefaultRoles}(\mathtt{provider\_slot}) \;\cup\; \mathrm{ClaimMappedRoles}(\mathtt{provider\_slot}, \mathtt{cert\_claims}) \;\cup\; \mathrm{ExplicitMemberships}(u)$$

$$\mathcal{R}(u) = \mathrm{Ancestors}^*\!\Big(\big(\mathcal{R}_0(u) \cup \mathrm{DirectAddRoles}(u)\big) \setminus \mathrm{DirectDropRoles}(u)\Big)$$

The effective permission mask $\mathtt{Perm}(u, s)$ on `ScopeId` $s$ evaluates in four deterministic bitwise stages:

$$\mathtt{RoleNet}(u, s) = \left(\bigcup_{r \in \mathcal{R}(u)} \mathtt{RoleAllow}_r(s)\right) \;\setminus\; \left(\bigcup_{r \in \mathcal{R}(u)} \mathtt{RoleGuard}_r(s)\right)$$

$$\mathtt{Perm}(u, s) = \Big(\big(\mathtt{RoleNet}(u, s) \cup \mathtt{UserAllow}_u(s)\big) \setminus \mathtt{UserDeny}_u(s)\Big) \;\cap\; \mathtt{Ceiling}(u)$$

This guarantees a strict, auditable 5-tier precedence hierarchy (highest priority first):
1. **Cryptographic Trust Ceiling (`Ceiling(u)`):** Bounds federated `roads` providers (`provider.allowed_perm_ceiling`) and delegated sub-authorities (`CertFlags::AUTHORITY`).
2. **Direct Principal `UserDeny`:** Surgical block placed directly on user $u$ overrides all role grants and direct user allows.
3. **Direct Principal `UserAllow`:** Surgical exception granted directly to user $u$ without minting an ad-hoc group.
4. **Role `GuardDeny`:** Restriction/hold role overrides permissive `RoleAllow` grants across any concurrent roles user $u$ holds.
5. **Stacked `RoleAllow` Union:** Combined capabilities from all active roles in $\mathcal{R}(u)$.

* **Fallback to Classic 9P Discretionary Mode (`ACL_EXPLICIT` Flag):** Each `ScopeId` records whether an explicit RBAC ACL governs that subtree. When `ScopeMode::ExplicitAcl` is active, $\mathtt{Perm}(u, s)$ is authoritative (optionally intersecting inode bits when `ScopeMode::IntersectPosix9P` is selected). When a path resolves to `ScopeId == 0` with `ScopeMode::LegacyGroups64Only`, `fossil01` falls back seamlessly to classic Plan 9 owner/group/other mode checking using the principal's pre-projected 64-bit `projected_groups64` bitmask.

---

## 3. Signed Binary Policy Format (`/n/dom/<dom>/rbac.policy`)

`/n/dom/<dom>/rbac.policy` is a self-contained, little-endian, 64-byte-aligned immutable snapshot signed by `da01` (`CertFlags::AUTHORITY` root `kid=1` or active operational signing key `kid=2`). All multi-byte integers are little-endian (`align == 1` wire decoding; zero host-endian pointer casts).

### 3.1 Binary File Envelope Layout

> **M0 amendment — versioned quota policy (`R9RBAC02`, version 2):**
> `R9RBAC01` v1 above remains decodable unchanged. Quantitative quotas use a
> new signed envelope with magic `R9RBAC02` and version `2`, reusing this
> 160-byte header, signature/body domains, and Sections 0-4, then adding the
> 32-byte `QuotaExtensionHeader` (`ext_magic = "R9QE0001"`), Section 6
> (`QuotaProfileTable`, 24-byte records) and Section 7 (`QuotaBindingTable`,
> 16-byte records) **before** the existing Section 5 IndexArena. Section `0x05`
> is occupied by the IndexArena and is never reused for quotas. The exact
> record layouts, mandatory profiles 0/1, five-tier lattice, binding kinds,
> canonical ordering, quantity parser, and full-u64 fencing are frozen in
> `docs/mesh-telemetry/decisions/policy.md`. `EffectivePermission` carries
> `{ perm_mask, quota_id }` with all existing allow/guard semantics preserved;
> the old lossy 32-bit `(perm_mask, quota_id)` replacement is not used.
> `StatefulHandle` remains eight bytes on the wire.

```text
+-----------------------------------------------------------------------+ 0
|                     SignedRbacHeader (160 Bytes)                      |
|  magic = "R9RBAC01" (8B) | version = 1 (2B) | issuer_kid (2B)         |
|  flags (4B)              | policy_seq (8B)  | issued_epoch (2B)       |
|  min_valid_epoch (2B)    | anon_perm_ceiling (2B) | reserved (2B)     |
|  domain_hash (16B: BLAKE3_128("r9 mesh authdom" || domain))           |
|  section_counts & byte_offsets (48B: 6 sections x {off_u32, cnt_u32}) |
|  body_blake3 (32B: BLAKE3("r9 rbac body v1" || bytes[160..EOF]))      |
|  ed25519_sig (64B: Ed25519 over "r9 rbac hdr sig" || bytes[0..96])    |
+-----------------------------------------------------------------------+ 160
| Section 0: ProviderTable      (N_prov  x 48B: `roads` ceilings/defaults)|
+-----------------------------------------------------------------------+
| Section 1: ClaimMapTable      (N_claim x 16B: (slot, bit) -> RoleId)  |
+-----------------------------------------------------------------------+
| Section 2: ScopeTrieTable     (N_scope x 24B: TPHT prefix -> ScopeId) |
+-----------------------------------------------------------------------+
| Section 3: ScopeRoleMatrix    (N_rule  x  8B: sorted (scope,role)->PM)|
+-----------------------------------------------------------------------+
| Section 4: PrincipalTable     (N_prin  x 24B: sorted (slot, uid))     |
+-----------------------------------------------------------------------+
| Section 5: IndexArena         (Packed u16 RoleId lists & UserOverride)|
+-----------------------------------------------------------------------+ EOF
```

### 3.2 Section Record Definitions

1. **`SignedRbacHeader` (`160` Bytes Exact):**
   * `magic[0..8]`: `b"R9RBAC01"`.
   * `policy_seq[16..24]` (`u64` LE): Strictly monotonic sequence counter. Servers **MUST** reject any reload where `new_hdr.policy_seq < active_policy_seq` (`RbacError::StalePolicySequence`), preventing replay rollback attacks.
   * `body_blake3[64..96]` (`[u8; 32]`): Unkeyed BLAKE3 digest of `"r9 rbac body v1"` concatenated with `bytes[160..EOF]`.
   * `ed25519_sig[96..160]` (`[u8; 64]`): Ed25519 signature verified against `da01`'s root or `CertFlags::AUTHORITY` key (`issuer_kid`) over `"r9 rbac hdr sig" || bytes[0..96]`.
2. **`ProviderRecord` (`48` Bytes, Section 0):**
   * `provider_slot: u16` (`0` = native domain; `1..=65534` = trusted `roads` provider index), `enabled: u8` (`0` = defederated, `1` = active), `crl_fail_closed: u8`.
   * `provider_domain_hash: [u8; 16]`, `allowed_groups64_ceiling: u64`, `allowed_perm_ceiling: u16`, `default_roles_off: u32`, `default_roles_len: u16`, `max_crl_staleness_sec: u32`, `reserved: [u8; 6]`.
3. **`ClaimMapRecord` (`16` Bytes, Section 1):**
   * Maps `(provider_slot: u16, claim_bit_index: u8, pad: u8, required_mask: u64)` $\to$ `(role_id: u16, pad2: u16)` so `roads`-attested claim bits automatically activate transitively closed local roles.
4. **`ScopeRecord` (`24` Bytes, Section 2 — Indexed in RAM via `ds/src/tpht/`):**
   * `path_hash64: u64` (`Keyed_BLAKE3` / salted path-prefix digest normalized without trailing `/`), `parent_scope_id: u16`, `scope_id: u16`, `scope_mode: u8` (`0` = `LegacyGroups64`, `1` = `ExplicitAcl`, `2` = `IntersectPosix9P`), `stateless_epoch: u16` (monotonic revocation epoch for `Immutable` `StatelessCap` tokens in this scope), `flags: u8`, `canon_path_off: u32` (collision-check slice in `IndexArena`), `canon_path_len: u16`, `reserved: u16`.
5. **`ScopeRoleRule` (`8` Bytes, Section 3 — Sorted by `((scope_id as u32) << 16) | (role_id as u32)`):**
   * `scope_id: u16`, `role_id: u16`, `allow_mask: u16` ($\mathtt{RoleAllow}_r(s)$), `guard_deny_mask: u16` ($\mathtt{RoleGuard}_r(s)$). Also loaded into an in-memory quotiented `TPHT` on `fossil01`/`exportfs` for single-probe $\mathcal{O}(1)$ lookup.
6. **`PrincipalRecord` (`24` Bytes, Section 4 — Sorted by `((provider_slot as u64) << 32) | (principal_uid as u64)`):**
   * `provider_slot: u16`, `flags: u16` (`0x0001` = `HAS_EXPLICIT_ROLES`, `0x0002` = `HAS_DROP_ROLES`), `principal_uid: u32`, `mapped_local_uid: u32` (`< 0x8000_0000` for native domain users; `0x8000_0000 | slot_hash` for federated `roads` users), `projected_groups64: u64`, `roles_off: u16`, `roles_len: u8`, `overrides_len: u8` (with `UserScopeOverride { scope_id: u16, allow: u16, deny: u16, pad: u16 }` records following immediately in `IndexArena`).

---

## 4. `#![forbid(unsafe_code)]` Reference Evaluator & DAG Compiler (`sys/src/lib/r9-rbac/`)

### 4.1 `#![no_std]` Server-Side Policy Verifier & `TPHT` Evaluator

The `r9-rbac` crate compiles under `#![no_std]` and `#![forbid(unsafe_code)]`, making it usable inside both kernel `port/src/exportfs.rs` and userspace `fossil01` / `cpusrv` / `factotum`:

```rust
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::vec::Vec;

pub const RBAC_MAGIC: &[u8; 8] = b"R9RBAC01";
pub const RBAC_HEADER_LEN: usize = 160;
pub const FEDERATED_UID_HIGH_BIT: u32 = 0x8000_0000;
pub const ANON_UID: u32 = 0xFFFF_FFFF;

#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PermMask(pub u16);

impl PermMask {
    pub const EMPTY: Self       = Self(0x0000);
    pub const WALK: Self        = Self(0x0001);
    pub const READ: Self        = Self(0x0002);
    pub const WRITE: Self       = Self(0x0004);
    pub const APPEND: Self      = Self(0x0008);
    pub const CREATE: Self      = Self(0x0010);
    pub const REMOVE: Self      = Self(0x0020);
    pub const STAT: Self        = Self(0x0040);
    pub const WSTAT: Self       = Self(0x0080);
    pub const EXEC: Self        = Self(0x0100);
    pub const LEASE_READ: Self  = Self(0x0200);
    pub const LEASE_WRITE: Self = Self(0x0400);
    pub const STREAM: Self      = Self(0x0800);
    pub const DELEGATE: Self    = Self(0x1000);
    pub const ALL_V1: Self      = Self(0x1FFF);

    #[inline]
    pub const fn union(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }

    #[inline]
    pub const fn intersect(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }

    #[inline]
    pub const fn difference(self, rhs: Self) -> Self {
        Self(self.0 & !rhs.0)
    }

    #[inline]
    pub const fn contains(self, need: Self) -> bool {
        (self.0 & need.0) == need.0
    }

    #[inline]
    pub const fn has_reserved_bits(self) -> bool {
        (self.0 & !Self::ALL_V1.0) != 0
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RbacError {
    TruncatedHeader,
    BadMagicOrVersion,
    ReservedBitsSet,
    DomainHashMismatch,
    StalePolicySequence,
    BodyDigestMismatch,
    InvalidSignature,
    SectionOutOfBounds,
    UntrustedOrDisabledProvider,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ScopeMode {
    LegacyGroups64   = 0,
    ExplicitAcl      = 1,
    IntersectPosix9P = 2,
}

#[derive(Copy, Clone, Debug)]
pub struct ScopeRuleEntry {
    pub scope_id: u16,
    pub role_id: u16,
    pub allow: PermMask,
    pub guard_deny: PermMask,
}

#[derive(Copy, Clone, Debug)]
pub struct UserScopeOverride {
    pub scope_id: u16,
    pub allow: PermMask,
    pub deny: PermMask,
}

/// Trait adapter over `ds::tpht::Tpht` so `ScopeId` path-segment walks and
/// `(scope_id, role_id)` lookups execute in a single quotiented cache-line read.
pub trait ScopeIndex {
    /// Looks up `(parent_scope_id, child_segment_bytes)` -> `Option<u16>` (`child_scope_id`).
    fn advance_scope(&self, parent_scope_id: u16, segment: &[u8]) -> Option<u16>;
    /// Looks up pre-folded `(scope_id, role_id)` -> `Option<(allow, guard_deny)>`.
    fn lookup_role_rule(&self, scope_id: u16, role_id: u16) -> Option<(PermMask, PermMask)>;
}

/// Pre-resolved session context cached per `(provider_slot, principal_uid, cert_claims)`
/// at the current `policy_seq` (zero heap allocation on cache hit).
pub struct ResolvedPrincipalCtx {
    pub validated_policy_seq: u64,
    pub provider_slot: u16,
    pub principal_uid: u32,
    pub mapped_local_uid: u32,
    pub projected_groups64: u64,
    pub perm_ceiling: PermMask,
    pub inline_roles: [u16; 16],
    pub role_count: u8,
    pub spill_roles: Vec<u16>,
    pub overrides: Vec<UserScopeOverride>,
}

impl ResolvedPrincipalCtx {
    #[inline]
    pub fn active_roles(&self) -> &[u16] {
        if (self.role_count as usize) <= self.inline_roles.len() {
            &self.inline_roles[..self.role_count as usize]
        } else {
            &self.spill_roles
        }
    }

    /// Evaluates effective 16-bit permissions for `scope_id` in O(k) bitwise ops,
    /// where k is the number of transitively-closed active roles (no DAG recursion).
    #[inline]
    pub fn evaluate_scope<I: ScopeIndex>(&self, idx: &I, scope_id: u16) -> PermMask {
        let mut allow = PermMask::EMPTY;
        let mut guard_deny = PermMask::EMPTY;

        for &role_id in self.active_roles() {
            if let Some((r_allow, r_guard)) = idx.lookup_role_rule(scope_id, role_id) {
                allow = allow.union(r_allow);
                guard_deny = guard_deny.union(r_guard);
            }
        }

        let mut net = allow.difference(guard_deny);

        for ov in &self.overrides {
            if ov.scope_id == scope_id {
                net = net.union(ov.allow).difference(ov.deny);
                break;
            }
        }

        net.intersect(self.perm_ceiling)
    }
}

/// Walk-time `ScopeId` transition executed inside `Twalk` / `Tcompound`:
/// Inherits `parent_scope_id` unless `(parent_scope_id, name)` hits a narrower ScopeId in TPHT.
#[inline]
pub fn resolve_child_scope_on_walk<I: ScopeIndex>(
    idx: &I,
    parent_scope_id: u16,
    child_name: &[u8],
) -> u16 {
    idx.advance_scope(parent_scope_id, child_name)
        .unwrap_or(parent_scope_id)
}
```

### 4.2 Compile-Time Kahn Topological DAG Folder (`r9-nixcfg` / `domctl`)

During `r9-rebuild switch` or `domctl rbac apply`, the policy compiler validates acyclicity across all `includes` edges using Kahn's topological sort and folds stacked role lineages and nested path scopes before signing `/n/dom/<dom>/rbac.policy`:

```rust
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Default)]
pub struct RawScopeDelta {
    pub grant: u16,
    pub narrow: u16,
    pub guard_deny: u16,
    pub replace_parent_scope: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RawRoleDef {
    pub id: u16,
    pub name: String,
    pub parents: Vec<u16>, // `includes = [ ... ]`
    pub groups64_bits: u64,
    pub scope_deltas: BTreeMap<u16, RawScopeDelta>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum DagCompileError {
    UnknownParentRole { role: u16, missing_parent: u16 },
    CyclicRoleHierarchy,
    ReservedPermissionBit { role: u16, scope: u16 },
}

pub struct CompiledRoleClosure {
    pub ancestor_roles: BTreeMap<u16, BTreeSet<u16>>, // RoleId -> {self + all ancestors}
    pub folded_groups64: BTreeMap<u16, u64>,
    pub matrix: BTreeMap<(u16, u16), (u16, u16)>,     // (ScopeId, RoleId) -> (allow, guard_deny)
}

/// Folds stacked role inheritance (`grant` / `narrow` / `guard_deny`) and nested
/// `ScopeId` prefix trees (`scope_topo_order` ordered root -> leaf) into an O(1) matrix.
pub fn compile_role_dag(
    roles: &[RawRoleDef],
    scope_topo_order: &[(u16, Option<u16>)], // (scope_id, parent_scope_id)
) -> Result<CompiledRoleClosure, DagCompileError> {
    let mut by_id: BTreeMap<u16, &RawRoleDef> = BTreeMap::new();
    let mut in_degree: BTreeMap<u16, usize> = BTreeMap::new();
    let mut children: BTreeMap<u16, Vec<u16>> = BTreeMap::new();

    for r in roles {
        by_id.insert(r.id, r);
        in_degree.insert(r.id, r.parents.len());
    }
    for r in roles {
        for &p in &r.parents {
            if !by_id.contains_key(&p) {
                return Err(DagCompileError::UnknownParentRole {
                    role: r.id,
                    missing_parent: p,
                });
            }
            children.entry(p).or_default().push(r.id);
        }
    }

    let mut queue: VecDeque<u16> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
        .collect();

    let mut topo_roles = Vec::with_capacity(roles.len());
    while let Some(id) = queue.pop_front() {
        topo_roles.push(id);
        if let Some(kids) = children.get(&id) {
            for &k in kids {
                if let Some(deg) = in_degree.get_mut(&k) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(k);
                    }
                }
            }
        }
    }

    if topo_roles.len() != roles.len() {
        return Err(DagCompileError::CyclicRoleHierarchy);
    }

    let mut ancestor_roles: BTreeMap<u16, BTreeSet<u16>> = BTreeMap::new();
    let mut folded_groups64: BTreeMap<u16, u64> = BTreeMap::new();
    let mut matrix: BTreeMap<(u16, u16), (u16, u16)> = BTreeMap::new();

    for &rid in &topo_roles {
        let r = by_id[&rid];
        let mut anc = BTreeSet::new();
        anc.insert(rid);
        let mut g64 = r.groups64_bits;

        for &p in &r.parents {
            if let Some(p_anc) = ancestor_roles.get(&p) {
                anc.extend(p_anc.iter().copied());
            }
            g64 |= folded_groups64.get(&p).copied().unwrap_or(0);
        }
        ancestor_roles.insert(rid, anc);
        folded_groups64.insert(rid, g64);

        for &(scope_id, parent_scope) in scope_topo_order {
            // 1. Fold parent roles at this exact scope_id
            let mut parent_role_allow = 0u16;
            let mut parent_role_guard = 0u16;
            for &p in &r.parents {
                if let Some(&(pa, pg)) = matrix.get(&(scope_id, p)) {
                    parent_role_allow |= pa;
                    parent_role_guard |= pg;
                }
            }

            // 2. Fold ancestor path scope for this role unless `replace_parent_scope` is set
            let delta = r.scope_deltas.get(&scope_id).cloned().unwrap_or_default();
            if ((delta.grant | delta.narrow | delta.guard_deny) & !0x1FFF) != 0 {
                return Err(DagCompileError::ReservedPermissionBit {
                    role: rid,
                    scope: scope_id,
                });
            }

            let (anc_scope_allow, anc_scope_guard) = match parent_scope {
                Some(ps) if !delta.replace_parent_scope => {
                    matrix.get(&(ps, rid)).copied().unwrap_or((0, 0))
                }
                Some(ps) => {
                    // Guardrail denies on parent directories remain inheritable even on private sub-enclaves
                    let (_, pg) = matrix.get(&(ps, rid)).copied().unwrap_or((0, 0));
                    (0, pg)
                }
                None => (0, 0),
            };

            let base_allow = parent_role_allow | anc_scope_allow;
            let effective_allow = (base_allow & !delta.narrow) | delta.grant;
            let effective_guard = parent_role_guard | anc_scope_guard | delta.guard_deny;

            if effective_allow != 0 || effective_guard != 0 {
                matrix.insert((scope_id, rid), (effective_allow, effective_guard));
            }
        }
    }

    Ok(CompiledRoleClosure {
        ancestor_roles,
        folded_groups64,
        matrix,
    })
}
```

---

## 5. Live Enforcement, Demotion Fencing & `QTLEASED` Cache Purge

When an administrator mutates access via any of the three administrative paths—**(1) Direct User Override**, **(2) Role/ACL Definition Edit**, or **(3) Role Membership Add/Drop**—`da01` increments `policy_seq` and writes `/n/dom/<dom>/rbac.policy`. Because every domain server (`exportfs`, `fossil01`, `venti01`, `cpusrv`) holds a `SharedRead` lease on `rbac.policy`, `da01` immediately pushes `Tlease_revoke` (`134`) over `MeshLane::Control`.

### 5.1 Decoupling `EXT_CAP_TOKEN` Identity from Mutable `policy_seq`

To avoid breaking active client mounts whenever an administrator tweaks a role, `EXT_CAP_TOKEN` (32 bytes) authenticates the **immutable session identity** minted during `Noise_IKpsk2` Message 2:

$$\mathtt{cap\_token} = \text{Keyed\_BLAKE3}\bigl(\mathtt{cap\_secret},\ \text{"r9 ext cap token"},\ s_c \parallel \mathtt{mapped\_uid} \parallel \mathtt{serial} \parallel \mathtt{cert\_claims} \parallel \mathtt{provider\_slot} \parallel \mathtt{server\_epoch}\bigr)$$

In `exportfs` / `fossil01`, the server's active capability table maps `cap_token` $\to$ `SessionAuthSlot`, which caches `ResolvedPrincipalCtx` tagged with `validated_policy_seq`. Whenever the server's atomic `active_policy_seq` advances past `slot.validated_policy_seq`, the very next `9P2000.aead` transaction lazily refreshes `slot.resolved_ctx` against the newly swapped `Arc<CompiledRbacPolicy>` in microseconds—requiring zero client re-handshakes.

### 5.2 Already-Open `StatefulHandle` Demotion Fencing (`ds/src/slab.rs`)

In classic UNIX and Plan 9, permission checks run only at `Topen`; a process holding an already-open file descriptor retains read/write access even after `chmod 000` or group removal. In Plan r9, RBAC demotions **MUST** fence already-open descriptors immediately:

> **M0 amendment (supersedes the low-32-bit note above):** the authoritative
> `policy_seq` is `u64` end to end. `HandlePermit`, `FidMeta`/`FidAction`,
> leases, caches, and invalidation compare the full `u64` and never truncate
> with `as u32`. The eight-byte wire `StatefulHandle` is unchanged; quota and
> generation metadata remain server-side. R9MS v1's `u32 policy_seq` uses
> checked encoding and returns an explicit overflow error above `u32::MAX`; the
> coherent feedback record carries the full `u64`. See
> `docs/mesh-telemetry/decisions/policy.md` §4 and
> `docs/mesh-telemetry/decisions/telemetry.md` §4.

Each 64-byte seqlock slot in `port/src/fid.rs` (`ds/src/slab.rs`) stores:
* `scope_id: u16` (resolved during `Twalk` / `Tcreate` via `resolve_child_scope_on_walk`).
* `open_req_perms: PermMask` (e.g., `READ` for `OREAD`, `READ | WRITE` for `ORDWR`, `APPEND` for `QTAPPEND` writes).
* `validated_policy_seq: u64` (full `policy_seq` under which `open_req_perms` was last verified; the former low-32-bit representation is superseded by the M0 amendment).
* Server-side quota binding metadata (`quota_id` and profile binding) that never appears in the eight-byte wire `StatefulHandle`.

On every `Tread`, `Twrite`, `Tstream`, `Tstat`, `Twstat`, or `Tremove` referencing a `StatefulHandle`:
1. **Fast Path (`99.999%` of I/O):** `slot.validated_policy_seq == active_policy_seq`. One 64-bit comparison; zero RBAC table touches.
2. **Policy-Advance Re-Verification Path:** If `slot.validated_policy_seq != active_policy_seq`, the server evaluates `perm = ctx.evaluate_scope(&policy, slot.scope_id)` and re-binds the server-side quota profile.
   * If `perm.contains(slot.open_req_perms)`, the server updates `slot.validated_policy_seq = active_policy_seq` and continues I/O seamlessly.
   * If `!perm.contains(slot.open_req_perms)`, the operation halts immediately and returns `Rerror("permission denied: rbac policy revoked")` without tearing down the pooled transport channel.

### 5.3 Proactive `QTLEASED` Client Page-Cache Purge (`Tlease_revoke`)

If `curly` (`cpu02`) holds a `SharedRead` or `ExclusiveWrite` lease (`QTLEASED`, `0x40`) on `/n/fossil/jv-tapeout/spec.txt` and is serving reads locally from `cpu02`'s `ds/aead_pager.rs` cache without contacting `fossil01`, handle fencing alone would not purge `cpu02`'s already-cached DRAM pages.

Therefore, upon hot-swapping `old_policy` $\to$ `new_policy`, `fossil01` runs a bounded lease-audit pass across active `LeaseRecord` entries whose `scope_id` appears in `changed_scopes(old_policy, new_policy)`:
* For each `client_id` in `LeaseRecord.sharers` (`ClientSet`), `fossil01` resolves the owning principal's `new_perm = evaluate_scope(new_policy, lease.scope_id)`.
* If a `SharedRead` holder lost `PermMask::READ | PermMask::LEASE_READ`, or an `ExclusiveWrite` holder lost `PermMask::WRITE | PermMask::LEASE_WRITE`, `fossil01` removes `client_id` from `LeaseRecord.sharers`, increments `lease_generation`, and transmits `Tlease_revoke` (`134`, `target_mode = 0 / None`) on `MeshLane::Control`.
* If the demoted client fails to return `Rlease_ack` (`135`) within `LEASE_ACK_TIMEOUT` (5 seconds), `fossil01` fences that `client_id` per Section 6.3.3 of `RFC 9200`.

### 5.4 Scoped `StatelessCap` Epoch Rotation for `Immutable` (`0x20`) Trees

Because `Immutable` (`0x20`) objects issue zero-RAM 36-byte `StatelessCap` bearer tokens (`EXT_STATELESS_CAP`), there is no per-FID slab slot on the server. To enforce read revocations on confidential `Immutable` datasets (such as proprietary model weights or archived snapshots) without invalidating cluster-wide `/bin` capabilities:

* `StatelessCap.authority_id_le` (`u32`) packs `((volume_id as u32) << 16) | (scope_id as u32)`.
* `StatelessCap.epoch_le` (`u16`) carries `ScopeRecord.stateless_epoch` from `rbac.policy`.
* Whenever an RBAC update narrows `READ` permissions or removes a member from a role governing `scope_id`, the policy compiler increments `ScopeRecord.stateless_epoch` for **only that `scope_id`** (and its descendant scopes). Any subsequent `Tread` presenting an older `StatelessCap.epoch_le < current_scope_stateless_epoch` is rejected in $\mathcal{O}(1)$ with `Eperm`, forcing the client to re-walk under the updated RBAC policy.

---

## 6. Declarative `r9-nixcfg` Schema & `domctl rbac` `rowan`-CST CLI

### 6.1 Complete `/cfg/r9/rbac.nix` Declarative Schema

Domain administrators author RBAC policy declaratively in `/cfg/r9/rbac.nix` (imported by `/cfg/r9/configuration.nix` on `da01`). Because `r9-nixcfg` parses standard Nix syntax, teams can also validate policies offline in Git CI via `nix flake check` or `r9-rebuild check`:

```nix
# /cfg/r9/rbac.nix — Sovereign RBAC, Stacked Inheritance & Federated `roads` Mapping
{ config, lib, ... }:
{
  mesh.rbac = {
    enable = true;

    # 1. Classic 64-Bit Group Bit Vocabulary (Projected into CapGrant & Legacy 9P Modes)
    groups64 = {
      dev         = 0;  # 0x0001
      stooges     = 1;  # 0x0002
      pair_ab     = 2;  # 0x0004
      audit       = 3;  # 0x0008
      archive     = 4;  # 0x0010
      secops      = 5;  # 0x0020 (Internal-only; excluded from all `roads` ceilings)
      jv_tapeout  = 12; # 0x1000
      gpu_infer   = 13; # 0x2000
      pub_discuss = 63; # 0x8000_0000_0000_0000
    };

    # 2. Tier-0 Anonymous Ceiling (Unauthenticated Noise_IKpsk2 Sessions)
    anonymous = {
      enable = true;
      permCeiling = [ "walk" "read" "stat" ]; # Strictly forbids StatefulHandle writes & leases
      acls."/n/fossil/public" = {
        mode = "explicit";
        grant = [ "walk" "read" "stat" ];
      };
    };

    # 3. Stacked Roles / Groups (Cycle-Checked & Transitively Folded at Compile Time)
    roles = {
      verified_visitor = {
        groups64 = [ "pub_discuss" "archive" ];
        acls = {
          "/n/fossil/public" = {
            mode = "explicit";
            grant = [ "walk" "read" "stat" "lease_read" "stream" ];
          };
          "/n/fossil/discuss" = {
            mode = "explicit";
            grant = [ "walk" "read" "append" "create" "stat" "lease_read" ];
          };
        };
      };

      eng_base = {
        includes = [ "verified_visitor" ];
        groups64 = [ "dev" ];
        acls."/usr/glenda/dev" = {
          mode = "explicit";
          grant = [ "walk" "read" "write" "create" "stat" "exec" "lease_read" "lease_write" ];
        };
      };

      silicon_eng = {
        includes = [ "eng_base" ];
        groups64 = [ "jv_tapeout" "gpu_infer" ];
        acls = {
          "/n/fossil/jv-tapeout" = {
            mode = "explicit";
            grant = [ "walk" "read" "write" "create" "stat" "lease_read" "lease_write" "stream" ];
          };
          "/n/fossil/jv-tapeout/frozen-gds" = {
            mode = "explicit";
            # Stacked refinement: narrows WRITE inherited from /n/fossil/jv-tapeout
            narrow = [ "write" "create" ];
          };
          "svc://gpu:compute" = {
            mode = "explicit";
            grant = [ "walk" "read" "write" "exec" "stream" ];
          };
        };
      };

      tapeout_lead = {
        includes = [ "silicon_eng" ];
        acls."/n/fossil/jv-tapeout/release-signoff" = {
          mode = "explicit";
          replaceParentScope = true; # Private signoff enclave; silicon_eng cannot walk
          grant = [ "walk" "read" "append" "create" "remove" "stat" "wstat" "lease_read" ];
        };
      };

      # Non-overridable Guardrail Role (overrides RoleAllow across all concurrent roles)
      legal_freeze_hold = {
        acls."/n/fossil/jv-tapeout" = {
          guardrailDeny = [ "write" "append" "create" "remove" "wstat" "lease_write" ];
        };
      };
    };

    # 4.Trusted `roads` Providers, Claim Mappings & Hard Ceilings
    roadsProviders = {
      "litho-jv.roads" = {
        slot = 1;
        enabled = true;
        caKid = 1;
        rootCaPub = "9b71c40e...";
        allowedGroups64Ceiling = [ "jv_tapeout" "gpu_infer" "archive" "audit" ];
        allowedPermCeiling = [
          "walk" "read" "write" "append" "create" "stat"
          "exec" "lease_read" "lease_write" "stream"
        ]; # `remove`, `wstat`, and `delegate` impossible even if litho-jv.roads is compromised
        defaultRoles = [ ];
        claimRoleMap = {
          "0x0001" = [ "silicon_eng" ]; # litho-jv claim bit 0 -> silicon_eng
        };
      };
    };

    # 5. Dynamic Role Memberships (Local Users & Federated `roads` Principals)
    memberships = {
      silicon_eng  = [ "local:1001" "local:1002" "litho-jv.roads:4011" ];
      tapeout_lead = [ "local:1003" ];
    };

    # 6. Surgical Per-User Modifications (Direct Role Add/Drop + Direct Path Allow/Deny)
    principalOverrides = {
      "local:1002" = { # curly
        addRoles  = [ ];
        dropRoles = [ ];
        acls."/n/fossil/jv-tapeout/release-signoff" = {
          # Direct per-user grant without promoting curly to full tapeout_lead
          allow = [ "walk" "read" "stat" ];
        };
      };

      "litho-jv.roads:4011" = {
        acls."svc://gpu:compute" = {
          # Direct per-user deny overriding silicon_eng's GPU execution grant
          deny = [ "exec" "stream" ];
        };
      };
    };
  };
}
```

### 6.2 `domctl rbac` Imperative CLI & Lossless `rowan`-CST Mutation

For rapid incident response and day-2 administration, `sys/src/libstd_r9/examples/domctl` provides `domctl rbac` subcommands that parse `/cfg/r9/rbac.nix` into a lossless `rnix` / `rowan` Concrete Syntax Tree, splice the target AST node **without stripping operator comments or formatting**, atomically write `/cfg/r9/rbac.nix.tmp` $\to$ `/cfg/r9/rbac.nix`, compile and sign `/n/dom/<dom>/rbac.policy` (`policy_seq + 1`), and trigger `QTLEASED` fleet invalidation:

```rc
# Path A: Modify a user's access directly (UserAllow / UserDeny on a path or service)
domctl rbac user-allow --principal local:1002 \
    --scope /n/fossil/jv-tapeout/release-signoff \
    --perms walk,read,stat

domctl rbac user-deny --principal litho-jv.roads:4011 \
    --scope svc://gpu:compute \
    --perms exec,stream

# Path B: Modify a role/group's ACLs or stacked parent inheritance (`includes`)
domctl rbac role-grant --role silicon_eng \
    --scope /n/fossil/jv-tapeout/sim-logs \
    --perms walk,read,append,create

domctl rbac role-narrow --role silicon_eng \
    --scope /n/fossil/jv-tapeout/frozen-gds \
    --perms write,create

domctl rbac role-include --role tapeout_lead --add-parent audit_viewer

# Path C: Add or drop a user from a role/group (zero MeshCert re-issuance!)
domctl rbac member-add  --role legal_freeze_hold --principal local:1001
domctl rbac member-drop --role silicon_eng       --principal litho-jv.roads:4011

# Explain / Dry-Run Audit: Prints exact winning precedence rule & ceiling mask
domctl rbac explain --principal litho-jv.roads:4011 --scope svc://gpu:compute
# Output:
#   principal:     litho-jv.roads:4011 (slot=1, mapped_uid=0x80010fab)
#   active_roles:  [silicon_eng, eng_base, verified_visitor]
#   role_allow:    walk|read|write|exec|stream (0x0907)
#   guard_deny:    none (0x0000)
#   user_allow:    none (0x0000)
#   user_deny:     exec|stream (0x0900)  <-- principalOverrides."litho-jv.roads:4011"
#   ceiling:       0x0F5F (provider litho-jv.roads)
#   effective:     walk|read|write (0x0007) [policy_seq=42]
```

* **128-Byte `exec` Argument Safety (`STATE.md` Standing Rule):** All `domctl rbac` flags are concise tokens well under Plan r9's 128-byte per-`argv` kernel `exec(2)` limit; batch transactions may also be piped over standard input via `domctl rbac batch < changes.Batch` without large command-line arguments.

---

## 7. Security Considerations

1. **Anti-Rollback & Signature Binding:** Every server node verifies `SignedRbacHeader.ed25519_sig`, `domain_hash`, `body_blake3`, and `new_hdr.policy_seq >= active_policy_seq` before swapping its active policy pointer. A compromised storage relay or MITM cannot downgrade `rbac.policy` to an older permissive sequence number.
2. **Zero Metadata Leakage on `WALK` Denial:** Checking `PermMask::WALK` at each step of `Twalk` (and inside `Tcompound` prefix walks) guarantees that unauthorized callers receive `Rerror("permission denied")` before any target `Qid.path`, `Qid.vers`, file size, or child entry existence crosses the wire.
3. **Sub-Authority & `roads` Ceiling Invariance:** Applying `Ceiling(u)` as the final outermost intersection (`& self.perm_ceiling` and `& provider.allowed_groups64_ceiling`) mathematically guarantees that neither stacked inheritance bugs nor mistaken `UserAllow` rules can elevate an external federated identity above its provider trust ceiling.
4. **Atomic Epoch Fencing Without Connection Storms:** Lazy `validated_policy_seq` re-checking on `StatefulHandle` slots combined with targeted `ClientSet` `Tlease_revoke` callbacks enforces instant demotions while keeping multi-user pooled node-to-node `9P2000.aead` transport sessions alive.

---

## 8. Verification Gate Pins

Implementations of `R9-RBAC-01` across `sys/src/lib/r9-rbac/`, `sys/src/lib/r9-nixcfg/`, `port/src/exportfs.rs`, `sys/src/cmd/fossil/`, and `sys/src/libstd_r9/examples/domctl/` **SHALL** pass the following deterministic automated gates on `x86_64` and `aarch64`:

* `rbac_dag_compiler_rejects_cyclic_role_includes`: Verifies that a 2-node or 3-node cycle (`A -> B -> C -> A`) fails closed during `compile_role_dag` with `DagCompileError::CyclicRoleHierarchy`.
* `rbac_stacked_inheritance_folds_grant_narrow_and_guardrail_deny`: Verifies parent-to-child capability inheritance, child `narrow` refinement on frozen subtrees, and non-overridable `guardrailDeny` (`legal_freeze_hold`) stripping `WRITE` across concurrent permissive roles.
* `rbac_precedence_user_allow_user_deny_and_provider_ceiling`: Verifies that `UserAllow` overrides `GuardDeny`, `UserDeny` overrides `UserAllow` and `RoleAllow`, and `Ceiling(u)` strictly bounds `UserAllow` for federated `roads` sessions.
* `rbac_live_member_drop_fences_open_stateful_handle_and_purges_qtleased_cache`: Opens a `QTLEASED` file for read/write under `silicon_eng`, drops the user from `silicon_eng` via `domctl rbac member-drop` (zero `MeshCert` re-issuance), and asserts: (a) `Tlease_revoke` (`134`) purges the client's cached pages, and (b) the next `Twrite`/`Tread` on the already-open `StatefulHandle` fails with `Eperm` while sibling users on the same pooled socket continue uninterrupted.
* `rbac_stateless_cap_scope_epoch_bump_revokes_immutable_subtree_only`: Drops read access on `/n/venti/proprietary-weights`, confirming its `ScopeRecord.stateless_epoch` advances and rejects cached 36-byte `StatelessCap` reads while `/bin` `StatelessCap` tokens remain valid.
* `domctl_rbac_rowan_cst_mutation_preserves_nix_comments_and_bumps_policy_seq`: Runs `domctl rbac member-add`, `role-grant`, and `user-deny` against a commented `/cfg/r9/rbac.nix`, asserting 100% comment preservation and valid `SignedRbacHeader` `policy_seq` increment.