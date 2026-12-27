//! RBAC policy evaluation and the `R9RBAC01` wire format.
//!
//! `domctl`, `exportfs` and Fossil share the little-endian policy codec.
//! Precomputed role tables avoid recursive inheritance walks on the I/O path.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod membership;
pub mod quota;
pub use quota::{
    EffectivePermission, QuotaBinding, QuotaBindingKind, QuotaError, QuotaPolicy, QuotaProfile,
    QuotaProfileId, parse_qos_class, parse_quantity,
};

use alloc::borrow::ToOwned;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crypto::cert::Ed25519Verifier;
use crypto::mac::Blake3;

/// The `R9RBAC01` file magic.
pub const RBAC_MAGIC: &[u8; 8] = b"R9RBAC01";
/// The signed header length.
pub const RBAC_HEADER_LEN: usize = 160;
/// The supported policy format version.
pub const RBAC_VERSION_V1: u16 = 1;

/// The fixed record widths.
pub const PROVIDER_REC_LEN: usize = 48;
pub const CLAIM_REC_LEN: usize = 16;
pub const SCOPE_REC_LEN: usize = 24;
pub const RULE_REC_LEN: usize = 8;
pub const PRINCIPAL_REC_LEN: usize = 24;
pub const USER_OVERRIDE_REC_LEN: usize = 8;

/// The upper half of the local UID space belongs to federated principals.
pub const FEDERATED_UID_HIGH_BIT: u32 = 0x8000_0000;
/// The anonymous principal UID.
pub const ANON_UID: u32 = 0xFFFF_FFFF;
/// The reserved synthetic role carrying Tier-0 anonymous scope grants.
pub const ANON_ROLE_ID: u16 = 0xFFFF;

/// Normalizes a filesystem or `svc://` scope path to canonical form.
pub fn normalize_scope_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("svc://") {
        let (host, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let mut stack: Vec<&str> = Vec::new();
        for seg in tail.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    let _ = stack.pop();
                }
                other => stack.push(other),
            }
        }
        let mut out = String::from("svc://");
        out.push_str(host);
        for seg in stack {
            out.push('/');
            out.push_str(seg);
        }
        return out;
    }
    let mut stack: Vec<&str> = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for seg in stack {
        out.push('/');
        out.push_str(seg);
    }
    out
}

/// Derives the local UID for a federated `roads` principal.
///
/// Native-domain UIDs stay below `0x8000_0000`; a non-zero provider slot is
/// hashed into the upper partition so a remote `roads_uid` can never collide
/// with a native file owner. `ANON_UID` is reserved and never returned.
pub fn derive_federated_local_uid(
    domain_hash: &[u8; 16],
    provider_slot: u16,
    roads_uid: u32,
) -> u32 {
    if provider_slot == 0 {
        return roads_uid & 0x7FFF_FFFF;
    }
    let mut key = [0u8; 32];
    key[0..16].copy_from_slice(domain_hash);
    key[16..32].copy_from_slice(b"r9 fed uid map01");
    let mut msg = [0u8; 6];
    msg[0..2].copy_from_slice(&provider_slot.to_le_bytes());
    msg[2..6].copy_from_slice(&roads_uid.to_le_bytes());
    let mut hasher = Blake3::new_keyed(&key);
    hasher.update(b"r9 roads uid");
    hasher.update(&msg);
    let digest = hasher.finalize();
    let raw31 = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) & 0x7FFF_FFFF;
    let candidate = FEDERATED_UID_HIGH_BIT | raw31;
    if candidate == ANON_UID { FEDERATED_UID_HIGH_BIT | 0x7FFF_FFFE } else { candidate }
}

/// The header signature domain separator.
pub const RBAC_HEADER_SIG_DOMAIN: &[u8] = b"r9 rbac hdr sig";
/// The header signature domain separator (the documented spelling).
pub const RBAC_SIG_DOMAIN: &[u8] = b"r9 rbac hdr sig";
/// The body digest domain separator.
pub const RBAC_BODY_DOMAIN: &[u8] = b"r9 rbac body v1";

/// The 16-bit fine-grained permission mask.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PermMask(pub u16);

impl PermMask {
    pub const EMPTY: Self = Self(0x0000);
    pub const WALK: Self = Self(0x0001);
    pub const READ: Self = Self(0x0002);
    pub const WRITE: Self = Self(0x0004);
    pub const APPEND: Self = Self(0x0008);
    pub const CREATE: Self = Self(0x0010);
    pub const REMOVE: Self = Self(0x0020);
    pub const STAT: Self = Self(0x0040);
    pub const WSTAT: Self = Self(0x0080);
    pub const EXEC: Self = Self(0x0100);
    pub const LEASE_READ: Self = Self(0x0200);
    pub const LEASE_WRITE: Self = Self(0x0400);
    pub const STREAM: Self = Self(0x0800);
    pub const DELEGATE: Self = Self(0x1000);
    pub const ALL_V1: Self = Self(0x1FFF);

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
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn has_reserved_bits(self) -> bool {
        (self.0 & !Self::ALL_V1.0) != 0
    }
}

impl core::ops::BitOr for PermMask {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl core::ops::BitOrAssign for PermMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl core::ops::BitAnd for PermMask {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        self.intersect(rhs)
    }
}

impl core::ops::Not for PermMask {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// The policy refusals.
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
    InvalidRecord,
    InvalidQuotaRecord,
}

/// How a path scope resolves authorization.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum ScopeMode {
    #[default]
    LegacyGroups64 = 0,
    ExplicitAcl = 1,
    IntersectPosix9P = 2,
}

impl ScopeMode {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::LegacyGroups64),
            1 => Some(Self::ExplicitAcl),
            2 => Some(Self::IntersectPosix9P),
            _ => None,
        }
    }
}

/// A trusted `roads` provider's hard ceiling and defaults.
#[derive(Clone, Debug)]
pub struct ProviderRecord {
    pub provider_slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub provider_domain_hash: [u8; 16],
    pub allowed_groups64_ceiling: u64,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<u16>,
    pub max_crl_staleness_sec: u32,
}

/// A `roads` claim-bit to local-role mapping.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClaimMapRecord {
    pub provider_slot: u16,
    pub claim_bit_index: u8,
    pub required_mask: u64,
    pub role_id: u16,
}

/// A path scope and its epoch.
#[derive(Clone, Debug)]
pub struct ScopeRecord {
    pub scope_id: u16,
    pub parent_scope_id: u16,
    pub canon_path: String,
    pub path_hash64: u64,
    pub scope_mode: ScopeMode,
    pub stateless_epoch: u16,
    pub flags: u8,
}

/// A pre-folded `(scope, role)` allow/guard rule.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ScopeRuleEntry {
    pub scope_id: u16,
    pub role_id: u16,
    pub allow: PermMask,
    pub guard_deny: PermMask,
}

/// A direct per-principal scope override.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct UserScopeOverride {
    pub scope_id: u16,
    pub allow: PermMask,
    pub deny: PermMask,
}

/// A principal's pre-resolved roles and overrides.
#[derive(Clone, Debug)]
pub struct PrincipalRecord {
    pub provider_slot: u16,
    pub flags: u16,
    pub principal_uid: u32,
    pub mapped_local_uid: u32,
    pub projected_groups64: u64,
    pub active_roles: Vec<u16>,
    pub overrides: Vec<UserScopeOverride>,
}

pub const PRIN_FLAG_HAS_EXPLICIT_ROLES: u16 = 0x0001;
pub const PRIN_FLAG_HAS_DROP_ROLES: u16 = 0x0002;

/// The decoded signed header.
#[derive(Clone, Debug)]
pub struct DecodedRbacHeader {
    pub version: u16,
    pub issuer_kid: u16,
    pub flags: u32,
    pub policy_seq: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
    pub anon_perm_ceiling: PermMask,
    pub domain_hash: [u8; 16],
    pub provider_count: u16,
    pub claim_count: u16,
    pub scope_count: u16,
    pub rule_count: u32,
    pub principal_count: u16,
    pub arena_byte_len: u32,
    pub body_blake3: [u8; 32],
    pub ed25519_sig: [u8; 64],
}

/// The unsigned policy tables, ready for serialization.
#[derive(Clone, Debug)]
pub struct PolicyTables {
    pub domain_hash: [u8; 16],
    pub anon_perm_ceiling: PermMask,
    pub providers: Vec<ProviderRecord>,
    pub claim_maps: Vec<ClaimMapRecord>,
    pub scopes: Vec<ScopeRecord>,
    pub scope_role_rules: Vec<ScopeRuleEntry>,
    pub principals: Vec<PrincipalRecord>,
}

/// A verified policy image.
#[derive(Clone, Debug)]
pub struct DecodedPolicy {
    pub header: DecodedRbacHeader,
    pub providers: Vec<ProviderRecord>,
    pub claim_maps: Vec<ClaimMapRecord>,
    pub scopes: Vec<ScopeRecord>,
    pub scope_role_rules: Vec<ScopeRuleEntry>,
    pub principals: Vec<PrincipalRecord>,
}

/// A verified version-2 (or compatibility version-1) policy plus quota tables.
#[derive(Clone, Debug)]
pub struct DecodedPolicyV2 {
    pub base: DecodedPolicy,
    pub quota: QuotaPolicy,
}

impl DecodedPolicyV2 {
    pub fn header(&self) -> &DecodedRbacHeader {
        &self.base.header
    }

    pub fn effective_permission(
        &self,
        ctx: &ResolvedPrincipalCtx,
        scope_id: u16,
    ) -> Result<EffectivePermission, QuotaError> {
        self.quota.effective_permission(&self.base, ctx, scope_id)
    }

    pub fn tables(&self) -> PolicyTables {
        self.base.tables()
    }
}

impl core::ops::Deref for DecodedPolicyV2 {
    type Target = DecodedPolicy;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl DecodedPolicy {
    pub fn provider(&self, slot: u16) -> Option<&ProviderRecord> {
        self.providers.iter().find(|p| p.provider_slot == slot)
    }

    pub fn scope_by_path(&self, path: &str) -> Option<&ScopeRecord> {
        let norm = normalize_scope_path(path);
        if norm.starts_with("svc://") {
            return self
                .scopes
                .iter()
                .filter(|s| {
                    s.canon_path.starts_with("svc://")
                        && (s.canon_path == norm
                            || (norm.starts_with(&s.canon_path)
                                && norm.as_bytes().get(s.canon_path.len()) == Some(&b'/')))
                })
                .max_by_key(|s| s.canon_path.len());
        }
        self.scopes
            .iter()
            .filter(|s| {
                !s.canon_path.starts_with("svc://")
                    && (s.canon_path == "/"
                        || s.canon_path == norm
                        || (norm.starts_with(&s.canon_path)
                            && norm.as_bytes().get(s.canon_path.len()) == Some(&b'/')))
            })
            .max_by_key(|s| s.canon_path.len())
    }

    pub fn principal(&self, slot: u16, uid: u32) -> Option<&PrincipalRecord> {
        self.principals.iter().find(|p| p.provider_slot == slot && p.principal_uid == uid)
    }

    /// Resolves the effective permission mask for a recorded principal.
    pub fn eval_principal_perm(&self, p: &PrincipalRecord, scope_id: u16) -> PermMask {
        let ceiling = self.provider(p.provider_slot).map_or(PermMask::EMPTY, |provider| {
            if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY }
        });
        self.eval_roles_scope(&p.active_roles, &p.overrides, scope_id, ceiling)
    }

    /// Resolves a principal (recorded or transient) to a cached evaluation context.
    ///
    /// A principal not in `PrincipalTable` still receives its provider's default
    /// roles and any claim-mapped roles; this is how a federated session with no
    /// local override is evaluated without writing a row per user.
    pub fn resolve_principal(
        &self,
        provider_slot: u16,
        principal_uid: u32,
        claim_bits: u64,
    ) -> Option<ResolvedPrincipalCtx> {
        if principal_uid == ANON_UID {
            return Some(self.resolve_anonymous());
        }
        let provider = self.provider(provider_slot)?;
        let principal = self.principal(provider_slot, principal_uid);
        let mapped_local_uid = principal.map_or_else(
            || derive_federated_local_uid(&self.header.domain_hash, provider_slot, principal_uid),
            |p| p.mapped_local_uid,
        );
        if !provider.enabled {
            return Some(ResolvedPrincipalCtx::new(
                self.header.policy_seq,
                provider_slot,
                principal_uid,
                mapped_local_uid,
                0,
                PermMask::EMPTY,
                Vec::new(),
                Vec::new(),
            ));
        }

        let has_dropped_roles = principal.is_some_and(|p| p.flags & PRIN_FLAG_HAS_DROP_ROLES != 0);

        let mut roles: BTreeSet<u16> = BTreeSet::new();
        if !has_dropped_roles {
            roles.extend(provider.default_roles.iter().copied());
            for claim in &self.claim_maps {
                if claim.provider_slot == provider_slot
                    && claim.required_mask != 0
                    && (claim_bits & claim.required_mask) == claim.required_mask
                {
                    roles.insert(claim.role_id);
                }
            }
        }
        if let Some(p) = principal {
            roles.extend(p.active_roles.iter().copied());
        }

        let ceiling = provider.allowed_perm_ceiling;
        let overrides = principal.map_or_else(Vec::new, |p| p.overrides.clone());
        let projected_groups64 =
            principal.map_or(0, |p| p.projected_groups64 & provider.allowed_groups64_ceiling);
        Some(ResolvedPrincipalCtx::new(
            self.header.policy_seq,
            provider_slot,
            principal_uid,
            mapped_local_uid,
            projected_groups64,
            ceiling,
            roles.into_iter().collect(),
            overrides,
        ))
    }

    /// Resolves the anonymous Tier-0 context.
    pub fn resolve_anonymous(&self) -> ResolvedPrincipalCtx {
        ResolvedPrincipalCtx::new(
            self.header.policy_seq,
            0,
            ANON_UID,
            ANON_UID,
            0,
            self.header.anon_perm_ceiling,
            alloc::vec![ANON_ROLE_ID],
            Vec::new(),
        )
    }

    fn eval_roles_scope(
        &self,
        roles: &[u16],
        overrides: &[UserScopeOverride],
        scope_id: u16,
        ceiling: PermMask,
    ) -> PermMask {
        let mut allow = PermMask::EMPTY;
        let mut guard = PermMask::EMPTY;
        for &role in roles {
            let key = ((scope_id as u32) << 16) | role as u32;
            if let Ok(idx) = self
                .scope_role_rules
                .binary_search_by_key(&key, |r| ((r.scope_id as u32) << 16) | r.role_id as u32)
            {
                let rule = &self.scope_role_rules[idx];
                allow = allow.union(rule.allow);
                guard = guard.union(rule.guard_deny);
            }
        }
        let mut net = allow.difference(guard);
        let mut ov_allow = PermMask::EMPTY;
        let mut ov_deny = PermMask::EMPTY;
        for ov in overrides {
            if ov.scope_id == scope_id {
                ov_allow = ov_allow.union(ov.allow);
                ov_deny = ov_deny.union(ov.deny);
            }
        }
        net = net.union(ov_allow).difference(ov_deny);
        net.intersect(ceiling)
    }

    pub fn tables(&self) -> PolicyTables {
        PolicyTables {
            domain_hash: self.header.domain_hash,
            anon_perm_ceiling: self.header.anon_perm_ceiling,
            providers: self.providers.clone(),
            claim_maps: self.claim_maps.clone(),
            scopes: self.scopes.clone(),
            scope_role_rules: self.scope_role_rules.clone(),
            principals: self.principals.clone(),
        }
    }
}

/// A pre-resolved principal context, cached under `validated_policy_seq`.
#[derive(Clone, Debug)]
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
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        validated_policy_seq: u64,
        provider_slot: u16,
        principal_uid: u32,
        mapped_local_uid: u32,
        projected_groups64: u64,
        perm_ceiling: PermMask,
        roles: Vec<u16>,
        overrides: Vec<UserScopeOverride>,
    ) -> Self {
        let Ok(role_count) = u8::try_from(roles.len()) else {
            return Self {
                validated_policy_seq,
                provider_slot,
                principal_uid,
                mapped_local_uid,
                projected_groups64,
                perm_ceiling: PermMask::EMPTY,
                inline_roles: [0; 16],
                role_count: 0,
                spill_roles: Vec::new(),
                overrides: Vec::new(),
            };
        };
        let mut inline = [0u16; 16];
        let mut spill = Vec::new();
        if roles.len() <= inline.len() {
            inline[..roles.len()].copy_from_slice(&roles);
        } else {
            spill = roles;
        }
        Self {
            validated_policy_seq,
            provider_slot,
            principal_uid,
            mapped_local_uid,
            projected_groups64,
            perm_ceiling,
            inline_roles: inline,
            role_count,
            spill_roles: spill,
            overrides,
        }
    }

    #[inline]
    pub fn active_roles(&self) -> &[u16] {
        if (self.role_count as usize) <= self.inline_roles.len() && self.spill_roles.is_empty() {
            &self.inline_roles[..self.role_count as usize]
        } else {
            &self.spill_roles
        }
    }

    #[inline]
    pub fn evaluate_scope<I: ScopeIndex>(&self, idx: &I, scope_id: u16) -> PermMask {
        let mut allow = PermMask::EMPTY;
        let mut guard = PermMask::EMPTY;
        for &role in self.active_roles() {
            if let Some((r_allow, r_guard)) = idx.lookup_role_rule(scope_id, role) {
                allow = allow.union(r_allow);
                guard = guard.union(r_guard);
            }
        }
        let mut net = allow.difference(guard);
        let mut ov_allow = PermMask::EMPTY;
        let mut ov_deny = PermMask::EMPTY;
        for ov in &self.overrides {
            if ov.scope_id == scope_id {
                ov_allow = ov_allow.union(ov.allow);
                ov_deny = ov_deny.union(ov.deny);
            }
        }
        net = net.union(ov_allow).difference(ov_deny);
        net.intersect(self.perm_ceiling)
    }
}

/// The quotiented `(scope, role)` and walk-transition index.
pub trait ScopeIndex {
    fn advance_scope(&self, parent_scope_id: u16, segment: &[u8]) -> Option<u16>;
    fn lookup_role_rule(&self, scope_id: u16, role_id: u16) -> Option<(PermMask, PermMask)>;
}

/// A `ScopeIndex` backed by a decoded policy's contiguous tables.
pub struct PolicyScopeIndex<'a> {
    policy: &'a DecodedPolicy,
}

impl<'a> PolicyScopeIndex<'a> {
    pub fn new(policy: &'a DecodedPolicy) -> Self {
        Self { policy }
    }
}

impl ScopeIndex for PolicyScopeIndex<'_> {
    fn advance_scope(&self, parent_scope_id: u16, segment: &[u8]) -> Option<u16> {
        if segment.contains(&b'/') {
            let mut cur = parent_scope_id;
            for part in segment.split(|&b| b == b'/') {
                cur = self.advance_scope(cur, part).unwrap_or(cur);
            }
            return Some(cur);
        }
        if segment.is_empty() || segment == b"." {
            return Some(parent_scope_id);
        }
        if segment == b".." {
            return self.policy.scopes.get(parent_scope_id as usize).map(|s| s.parent_scope_id);
        }
        self.policy.scopes.iter().find_map(|scope| {
            if scope.scope_id == 0 || scope.parent_scope_id != parent_scope_id {
                return None;
            }
            let leaf = scope.canon_path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            (leaf.as_bytes() == segment).then_some(scope.scope_id)
        })
    }

    fn lookup_role_rule(&self, scope_id: u16, role_id: u16) -> Option<(PermMask, PermMask)> {
        let key = ((scope_id as u32) << 16) | role_id as u32;
        self.policy
            .scope_role_rules
            .binary_search_by_key(&key, |r| ((r.scope_id as u32) << 16) | r.role_id as u32)
            .ok()
            .map(|idx| {
                let rule = &self.policy.scope_role_rules[idx];
                (rule.allow, rule.guard_deny)
            })
    }
}

/// Walk-time scope transition: inherit the parent unless the child segment
/// matches a narrower scope.
#[inline]
pub fn resolve_child_scope_on_walk<I: ScopeIndex>(
    idx: &I,
    parent_scope_id: u16,
    child_name: &[u8],
) -> u16 {
    idx.advance_scope(parent_scope_id, child_name).unwrap_or(parent_scope_id)
}

/// The result of re-validating an already-open handle.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HandleCheck {
    /// Fast path: the handle was validated under the active policy.
    Current,
    /// The policy advanced, the operation remains permitted, and the handle
    /// now carries the new sequence.
    Revalidated,
    /// The policy advanced and revoked one of the requested permissions.
    Denied,
}

/// The per-handle RBAC fields stored in a `StatefulHandle` slab slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct HandlePermit {
    pub scope_id: u16,
    pub open_req_perms: PermMask,
    pub validated_policy_seq: u64,
    pub quota_id: QuotaProfileId,
}

impl HandlePermit {
    pub fn new(scope_id: u16, open_req_perms: PermMask, policy_seq: u64) -> Self {
        Self {
            scope_id,
            open_req_perms,
            validated_policy_seq: policy_seq,
            quota_id: QuotaProfileId::UNLIMITED,
        }
    }

    pub fn new_effective(
        scope_id: u16,
        open_req_perms: PermMask,
        policy_seq: u64,
        quota_id: QuotaProfileId,
    ) -> Self {
        Self { scope_id, open_req_perms, validated_policy_seq: policy_seq, quota_id }
    }

    /// The per-transaction fast path / policy-advance re-verification.
    pub fn check<C: ScopeIndex>(
        &mut self,
        ctx: &ResolvedPrincipalCtx,
        idx: &C,
        active_policy_seq: u64,
    ) -> HandleCheck {
        if self.validated_policy_seq == active_policy_seq {
            return HandleCheck::Current;
        }
        if ctx.evaluate_scope(idx, self.scope_id).contains(self.open_req_perms) {
            self.validated_policy_seq = active_policy_seq;
            HandleCheck::Revalidated
        } else {
            HandleCheck::Denied
        }
    }

    /// Quota-aware live fencing with a full-width `u64` policy generation.
    pub fn check_effective(
        &mut self,
        effective: EffectivePermission,
        active_policy_seq: u64,
    ) -> HandleCheck {
        if self.validated_policy_seq == active_policy_seq
            && (self.quota_id == effective.quota_id || effective.quota_id == QuotaProfileId::INVALID)
        {
            return HandleCheck::Current;
        }
        if effective.perm_mask.contains(self.open_req_perms) {
            self.validated_policy_seq = active_policy_seq;
            self.quota_id = effective.quota_id;
            HandleCheck::Revalidated
        } else {
            HandleCheck::Denied
        }
    }

    /// Convenience form for a decoded policy.
    pub fn check_policy(
        &mut self,
        policy: &DecodedPolicy,
        ctx: &ResolvedPrincipalCtx,
    ) -> HandleCheck {
        let idx = PolicyScopeIndex::new(policy);
        self.check(ctx, &idx, policy.header.policy_seq)
    }
}

/// A lease holder whose cache must be audited after a policy swap.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LeaseMode {
    SharedRead,
    ExclusiveWrite,
}

impl LeaseMode {
    pub const fn needed_perms(self) -> PermMask {
        match self {
            Self::SharedRead => PermMask::READ.union(PermMask::LEASE_READ),
            Self::ExclusiveWrite => PermMask::WRITE.union(PermMask::LEASE_WRITE),
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LeaseHolder {
    pub client_id: u64,
    pub provider_slot: u16,
    pub principal_uid: u32,
    pub mode: LeaseMode,
}

/// The clients a bounded lease-audit pass must evict after a policy swap.
///
/// Only holders that were eligible under the old policy and lost the required
/// bits under the new one are returned; unaffected siblings are untouched.
pub fn lease_clients_to_revoke(
    old: &DecodedPolicy,
    new: &DecodedPolicy,
    scope_id: u16,
    holders: &[LeaseHolder],
) -> Vec<u64> {
    let mut out = BTreeSet::new();
    let old_idx = PolicyScopeIndex::new(old);
    let new_idx = PolicyScopeIndex::new(new);
    for holder in holders {
        let needed = holder.mode.needed_perms();
        let probes: &[u64] = if holder.provider_slot == 0 { &[0] } else { &[0, u64::MAX] };
        for &claims in probes {
            let Some(old_ctx) =
                old.resolve_principal(holder.provider_slot, holder.principal_uid, claims)
            else {
                continue;
            };
            if !old_ctx.evaluate_scope(&old_idx, scope_id).contains(needed) {
                continue;
            }
            let still_ok = new
                .resolve_principal(holder.provider_slot, holder.principal_uid, claims)
                .is_some_and(|new_ctx| new_ctx.evaluate_scope(&new_idx, scope_id).contains(needed));
            if !still_ok {
                out.insert(holder.client_id);
                break;
            }
        }
    }
    out.into_iter().collect()
}

/// Whether a scope epoch in a 36-byte `StatelessCap` is still current.
pub fn stateless_cap_epoch_current(policy: &DecodedPolicy, authority_id: u32, epoch: u16) -> bool {
    let scope_id = (authority_id & 0xFFFF) as u16;
    policy
        .scopes
        .get(scope_id as usize)
        .is_some_and(|scope| scope.scope_id == scope_id && scope.stateless_epoch == epoch)
}

/// Serialization refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SerializeError {
    TableCountOverflow(&'static str),
    ArenaOffsetOverflow,
    ReservedBitsSet,
    DuplicateSectionKey,
    InvalidQuotaRecord,
}

impl fmt::Display for SerializeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TableCountOverflow(table) => write!(f, "{table} count overflow"),
            Self::ArenaOffsetOverflow => write!(f, "IndexArena offset overflow"),
            Self::ReservedBitsSet => write!(f, "reserved permission bits set"),
            Self::DuplicateSectionKey => write!(f, "duplicate sorted table key"),
            Self::InvalidQuotaRecord => write!(f, "invalid quota policy record"),
        }
    }
}

/// The monotonic metadata signed into the header.
#[derive(Copy, Clone, Debug)]
pub struct SigningParams {
    pub issuer_kid: u16,
    pub flags: u32,
    pub policy_seq: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
}

/// Deterministically serializes and Ed25519-signs an `R9RBAC01` v1 policy.
pub fn encode_signed_policy<S: crypto::cert::Ed25519Signer>(
    signer: &S,
    signing_seed: &[u8; 32],
    tables: &PolicyTables,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    encode_signed_policy_inner(signer, signing_seed, tables, None, params)
}

/// Deterministically serializes and signs an `R9RBAC02` v2 policy with quota
/// sections 6 and 7 before the Section 5 IndexArena.
pub fn encode_signed_policy_v2<S: crypto::cert::Ed25519Signer>(
    signer: &S,
    signing_seed: &[u8; 32],
    tables: &PolicyTables,
    quota: &QuotaPolicy,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    encode_signed_policy_inner(signer, signing_seed, tables, Some(quota), params)
}

fn encode_signed_policy_inner<S: crypto::cert::Ed25519Signer>(
    signer: &S,
    signing_seed: &[u8; 32],
    tables: &PolicyTables,
    quota: Option<&QuotaPolicy>,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    if tables.anon_perm_ceiling.has_reserved_bits() {
        return Err(SerializeError::ReservedBitsSet);
    }
    if let Some(quota) = quota {
        quota.validate().map_err(|_| SerializeError::InvalidQuotaRecord)?;
    }
    let prov_cnt = u16::try_from(tables.providers.len())
        .map_err(|_| SerializeError::TableCountOverflow("ProviderTable"))?;
    let claim_cnt = u16::try_from(tables.claim_maps.len())
        .map_err(|_| SerializeError::TableCountOverflow("ClaimMapTable"))?;
    let scope_cnt = u16::try_from(tables.scopes.len())
        .map_err(|_| SerializeError::TableCountOverflow("ScopeTrieTable"))?;
    let rule_cnt = u32::try_from(tables.scope_role_rules.len())
        .map_err(|_| SerializeError::TableCountOverflow("ScopeRoleMatrix"))?;
    let prin_cnt = u16::try_from(tables.principals.len())
        .map_err(|_| SerializeError::TableCountOverflow("PrincipalTable"))?;

    let mut arena: Vec<u8> = Vec::with_capacity(4096);
    let align_arena_2 = |buf: &mut Vec<u8>| {
        if (buf.len() & 1) != 0 {
            buf.push(0);
        }
    };

    let mut providers: Vec<&ProviderRecord> = tables.providers.iter().collect();
    providers.sort_by_key(|p| p.provider_slot);
    if providers.windows(2).any(|w| w[0].provider_slot == w[1].provider_slot) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut sec_providers = Vec::with_capacity(providers.len() * PROVIDER_REC_LEN);
    for provider in providers {
        if provider.allowed_perm_ceiling.has_reserved_bits() {
            return Err(SerializeError::ReservedBitsSet);
        }
        align_arena_2(&mut arena);
        let def_off =
            u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let def_len = u16::try_from(provider.default_roles.len())
            .map_err(|_| SerializeError::TableCountOverflow("provider.default_roles"))?;
        for &role in &provider.default_roles {
            arena.extend_from_slice(&role.to_le_bytes());
        }

        let mut rec = [0u8; PROVIDER_REC_LEN];
        rec[0..2].copy_from_slice(&provider.provider_slot.to_le_bytes());
        rec[2] = u8::from(provider.enabled);
        rec[3] = u8::from(provider.crl_fail_closed);
        rec[4..20].copy_from_slice(&provider.provider_domain_hash);
        rec[20..28].copy_from_slice(&provider.allowed_groups64_ceiling.to_le_bytes());
        rec[28..30].copy_from_slice(&provider.allowed_perm_ceiling.0.to_le_bytes());
        rec[30..32].copy_from_slice(&def_len.to_le_bytes());
        rec[32..36].copy_from_slice(&def_off.to_le_bytes());
        rec[36..40].copy_from_slice(&provider.max_crl_staleness_sec.to_le_bytes());
        sec_providers.extend_from_slice(&rec);
    }

    let mut claims: Vec<&ClaimMapRecord> = tables.claim_maps.iter().collect();
    claims.sort_by_key(|c| (c.provider_slot, c.claim_bit_index, c.role_id));
    let mut sec_claims = Vec::with_capacity(claims.len() * CLAIM_REC_LEN);
    for claim in claims {
        let mut rec = [0u8; CLAIM_REC_LEN];
        rec[0..2].copy_from_slice(&claim.provider_slot.to_le_bytes());
        rec[2] = claim.claim_bit_index;
        rec[4..6].copy_from_slice(&claim.role_id.to_le_bytes());
        rec[8..16].copy_from_slice(&claim.required_mask.to_le_bytes());
        sec_claims.extend_from_slice(&rec);
    }

    let mut scopes: Vec<&ScopeRecord> = tables.scopes.iter().collect();
    scopes.sort_by_key(|s| s.scope_id);
    if scopes.windows(2).any(|w| w[0].scope_id == w[1].scope_id) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut sec_scopes = Vec::with_capacity(scopes.len() * SCOPE_REC_LEN);
    for scope in scopes {
        if scope.path_hash64 == 0 && scope.canon_path.is_empty() {
            return Err(SerializeError::ReservedBitsSet);
        }
        let path_off =
            u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let path_len = u16::try_from(scope.canon_path.len())
            .map_err(|_| SerializeError::TableCountOverflow("scope.canon_path"))?;
        arena.extend_from_slice(scope.canon_path.as_bytes());

        let mut rec = [0u8; SCOPE_REC_LEN];
        rec[0..8].copy_from_slice(&scope.path_hash64.to_le_bytes());
        rec[8..10].copy_from_slice(&scope.parent_scope_id.to_le_bytes());
        rec[10..12].copy_from_slice(&scope.scope_id.to_le_bytes());
        rec[12] = scope.scope_mode as u8;
        rec[13] = scope.flags;
        rec[14..16].copy_from_slice(&scope.stateless_epoch.to_le_bytes());
        rec[16..20].copy_from_slice(&path_off.to_le_bytes());
        rec[20..22].copy_from_slice(&path_len.to_le_bytes());
        sec_scopes.extend_from_slice(&rec);
    }

    let mut rules: Vec<&ScopeRuleEntry> = tables.scope_role_rules.iter().collect();
    rules.sort_by_key(|r| ((r.scope_id as u32) << 16) | r.role_id as u32);
    if rules.windows(2).any(|w| {
        ((w[0].scope_id as u32) << 16) | w[0].role_id as u32
            == ((w[1].scope_id as u32) << 16) | w[1].role_id as u32
    }) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut sec_rules = Vec::with_capacity(rules.len() * RULE_REC_LEN);
    for rule in rules {
        if rule.allow.has_reserved_bits() || rule.guard_deny.has_reserved_bits() {
            return Err(SerializeError::ReservedBitsSet);
        }
        let mut rec = [0u8; RULE_REC_LEN];
        rec[0..2].copy_from_slice(&rule.scope_id.to_le_bytes());
        rec[2..4].copy_from_slice(&rule.role_id.to_le_bytes());
        rec[4..6].copy_from_slice(&rule.allow.0.to_le_bytes());
        rec[6..8].copy_from_slice(&rule.guard_deny.0.to_le_bytes());
        sec_rules.extend_from_slice(&rec);
    }

    let mut principals: Vec<&PrincipalRecord> = tables.principals.iter().collect();
    principals.sort_by_key(|p| ((p.provider_slot as u64) << 32) | p.principal_uid as u64);
    if principals.windows(2).any(|w| {
        ((w[0].provider_slot as u64) << 32) | w[0].principal_uid as u64
            == ((w[1].provider_slot as u64) << 32) | w[1].principal_uid as u64
    }) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut sec_principals = Vec::with_capacity(principals.len() * PRINCIPAL_REC_LEN);
    for principal in principals {
        align_arena_2(&mut arena);
        let roles_word_off =
            u16::try_from(arena.len() / 2).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let roles_len = u8::try_from(principal.active_roles.len())
            .map_err(|_| SerializeError::TableCountOverflow("principal.active_roles"))?;
        let overrides_len = u8::try_from(principal.overrides.len())
            .map_err(|_| SerializeError::TableCountOverflow("principal.overrides"))?;
        for &role in &principal.active_roles {
            arena.extend_from_slice(&role.to_le_bytes());
        }
        let mut sorted_overrides: Vec<UserScopeOverride> = principal.overrides.clone();
        sorted_overrides.sort_by_key(|ov| ov.scope_id);
        if sorted_overrides.windows(2).any(|w| w[0].scope_id == w[1].scope_id) {
            return Err(SerializeError::DuplicateSectionKey);
        }
        for ov in &sorted_overrides {
            if ov.allow.has_reserved_bits() || ov.deny.has_reserved_bits() {
                return Err(SerializeError::ReservedBitsSet);
            }
            let mut rec = [0u8; USER_OVERRIDE_REC_LEN];
            rec[0..2].copy_from_slice(&ov.scope_id.to_le_bytes());
            rec[2..4].copy_from_slice(&ov.allow.0.to_le_bytes());
            rec[4..6].copy_from_slice(&ov.deny.0.to_le_bytes());
            arena.extend_from_slice(&rec);
        }

        let mut rec = [0u8; PRINCIPAL_REC_LEN];
        rec[0..2].copy_from_slice(&principal.provider_slot.to_le_bytes());
        rec[2..4].copy_from_slice(&principal.flags.to_le_bytes());
        rec[4..8].copy_from_slice(&principal.principal_uid.to_le_bytes());
        rec[8..12].copy_from_slice(&principal.mapped_local_uid.to_le_bytes());
        rec[12..20].copy_from_slice(&principal.projected_groups64.to_le_bytes());
        rec[20..22].copy_from_slice(&roles_word_off.to_le_bytes());
        rec[22] = roles_len;
        rec[23] = overrides_len;
        sec_principals.extend_from_slice(&rec);
    }

    while (arena.len() & 7) != 0 {
        arena.push(0);
    }
    let arena_len = u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;

    let mut quota_sections = Vec::new();
    let (out_magic, out_version): (&[u8; 8], u16) = if let Some(quota) = quota {
        let profile_count = u32::try_from(quota.profiles.len())
            .map_err(|_| SerializeError::TableCountOverflow("QuotaProfileTable"))?;
        if quota.profiles.len() > quota::QUOTA_MAX_PROFILES {
            return Err(SerializeError::TableCountOverflow("QuotaProfileTable"));
        }
        let binding_count = u32::try_from(quota.bindings.len())
            .map_err(|_| SerializeError::TableCountOverflow("QuotaBindingTable"))?;
        let profile_bytes = profile_count
            .checked_mul(quota::QUOTA_PROFILE_WIRE_LEN as u32)
            .ok_or(SerializeError::ArenaOffsetOverflow)?;
        let binding_bytes = binding_count
            .checked_mul(quota::QUOTA_BINDING_WIRE_LEN as u32)
            .ok_or(SerializeError::ArenaOffsetOverflow)?;
        quota_sections.extend_from_slice(quota::QUOTA_EXT_MAGIC);
        quota_sections.extend_from_slice(&profile_count.to_le_bytes());
        quota_sections.extend_from_slice(&binding_count.to_le_bytes());
        quota_sections.extend_from_slice(&profile_bytes.to_le_bytes());
        quota_sections.extend_from_slice(&binding_bytes.to_le_bytes());
        quota_sections.extend_from_slice(&[0u8; 8]);
        for profile in &quota.profiles {
            quota_sections.extend_from_slice(&profile.encode_le());
        }
        for binding in &quota.bindings {
            quota_sections.extend_from_slice(&binding.encode_le());
        }
        (quota::RBAC_MAGIC_V2, quota::RBAC_VERSION_V2)
    } else {
        (RBAC_MAGIC, RBAC_VERSION_V1)
    };

    let body_len = sec_providers.len()
        + sec_claims.len()
        + sec_scopes.len()
        + sec_rules.len()
        + sec_principals.len()
        + quota_sections.len()
        + arena.len();
    let mut out = Vec::with_capacity(RBAC_HEADER_LEN + body_len);
    out.resize(RBAC_HEADER_LEN, 0u8);
    out.extend_from_slice(&sec_providers);
    out.extend_from_slice(&sec_claims);
    out.extend_from_slice(&sec_scopes);
    out.extend_from_slice(&sec_rules);
    out.extend_from_slice(&sec_principals);
    out.extend_from_slice(&quota_sections);
    out.extend_from_slice(&arena);

    let body_digest = body_digest(&out[RBAC_HEADER_LEN..]);
    out[0..8].copy_from_slice(out_magic);
    out[8..10].copy_from_slice(&out_version.to_le_bytes());
    out[10..12].copy_from_slice(&params.issuer_kid.to_le_bytes());
    out[12..16].copy_from_slice(&params.flags.to_le_bytes());
    out[16..24].copy_from_slice(&params.policy_seq.to_le_bytes());
    out[24..26].copy_from_slice(&params.issued_epoch.to_le_bytes());
    out[26..28].copy_from_slice(&params.min_valid_epoch.to_le_bytes());
    out[28..30].copy_from_slice(&tables.anon_perm_ceiling.0.to_le_bytes());
    out[32..48].copy_from_slice(&tables.domain_hash);
    out[48..50].copy_from_slice(&prov_cnt.to_le_bytes());
    out[50..52].copy_from_slice(&claim_cnt.to_le_bytes());
    out[52..54].copy_from_slice(&scope_cnt.to_le_bytes());
    out[54..58].copy_from_slice(&rule_cnt.to_le_bytes());
    out[58..60].copy_from_slice(&prin_cnt.to_le_bytes());
    out[60..64].copy_from_slice(&arena_len.to_le_bytes());
    out[64..96].copy_from_slice(&body_digest);

    let sig = signer.sign(signing_seed, RBAC_SIG_DOMAIN, &out[0..96]);
    out[96..160].copy_from_slice(&sig);
    Ok(out)
}

/// Decodes and cryptographically verifies a v1 `R9RBAC01` policy image.
pub fn decode_and_verify<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
) -> Result<DecodedPolicy, RbacError> {
    let (base, _) = decode_and_verify_inner(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        lookup_authority_pub,
        false,
    )?;
    Ok(base)
}

/// Decodes and cryptographically verifies v1 (`R9RBAC01`) or v2 (`R9RBAC02`)
/// policy images, returning quota tables (v1 gets the default unlimited/anon
/// profiles).
pub fn decode_and_verify_v2<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
) -> Result<DecodedPolicyV2, RbacError> {
    let (base, quota) = decode_and_verify_inner(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        lookup_authority_pub,
        true,
    )?;
    Ok(DecodedPolicyV2 { base, quota })
}

fn decode_and_verify_inner<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    mut lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
    allow_v2: bool,
) -> Result<(DecodedPolicy, QuotaPolicy), RbacError> {
    if raw.len() < RBAC_HEADER_LEN {
        return Err(RbacError::TruncatedHeader);
    }
    let magic = &raw[0..8];
    let version = le16(&raw[8..10]);
    let is_v1 = magic == RBAC_MAGIC && version == RBAC_VERSION_V1;
    let is_v2 = magic == quota::RBAC_MAGIC_V2 && version == quota::RBAC_VERSION_V2;
    if !is_v1 && !(allow_v2 && is_v2) {
        return Err(RbacError::BadMagicOrVersion);
    }
    let issuer_kid = le16(&raw[10..12]);
    let flags = le32(&raw[12..16]);
    let policy_seq = le64(&raw[16..24]);
    if policy_seq < min_accepted_seq {
        return Err(RbacError::StalePolicySequence);
    }
    let issued_epoch = le16(&raw[24..26]);
    let min_valid_epoch = le16(&raw[26..28]);
    let anon_perm_ceiling = PermMask(le16(&raw[28..30]));
    let reserved = le16(&raw[30..32]);
    if reserved != 0 || anon_perm_ceiling.has_reserved_bits() {
        return Err(RbacError::ReservedBitsSet);
    }

    let mut domain_hash = [0u8; 16];
    domain_hash.copy_from_slice(&raw[32..48]);
    if &domain_hash != expected_domain_hash {
        return Err(RbacError::DomainHashMismatch);
    }

    let provider_count = le16(&raw[48..50]);
    let claim_count = le16(&raw[50..52]);
    let scope_count = le16(&raw[52..54]);
    let rule_count = le32(&raw[54..58]);
    let principal_count = le16(&raw[58..60]);
    let arena_byte_len = le32(&raw[60..64]);

    let mut body_blake3 = [0u8; 32];
    body_blake3.copy_from_slice(&raw[64..96]);
    let mut ed25519_sig = [0u8; 64];
    ed25519_sig.copy_from_slice(&raw[96..160]);

    let authority_pub = lookup_authority_pub(issuer_kid).ok_or(RbacError::InvalidSignature)?;
    if !verifier.verify_strict(&authority_pub, RBAC_SIG_DOMAIN, &raw[0..96], &ed25519_sig) {
        return Err(RbacError::InvalidSignature);
    }
    if !ct_eq_32(&body_digest(&raw[RBAC_HEADER_LEN..]), &body_blake3) {
        return Err(RbacError::BodyDigestMismatch);
    }

    let s0_len = (provider_count as usize)
        .checked_mul(PROVIDER_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s1_len =
        (claim_count as usize).checked_mul(CLAIM_REC_LEN).ok_or(RbacError::SectionOutOfBounds)?;
    let s2_len =
        (scope_count as usize).checked_mul(SCOPE_REC_LEN).ok_or(RbacError::SectionOutOfBounds)?;
    let s3_len =
        (rule_count as usize).checked_mul(RULE_REC_LEN).ok_or(RbacError::SectionOutOfBounds)?;
    let s4_len = (principal_count as usize)
        .checked_mul(PRINCIPAL_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s5_len = arena_byte_len as usize;

    let s0_off = RBAC_HEADER_LEN;
    let s1_off = s0_off + s0_len;
    let s2_off = s1_off + s1_len;
    let s3_off = s2_off + s2_len;
    let s4_off = s3_off + s3_len;
    let s4_end = s4_off + s4_len;
    let mut quota_ext: Option<(usize, usize, usize, usize)> = None;
    let s5_off = if is_v2 {
        let ext_off = s4_end;
        let ext = raw
            .get(ext_off..ext_off + quota::QUOTA_EXT_HEADER_LEN)
            .ok_or(RbacError::SectionOutOfBounds)?;
        if &ext[0..8] != quota::QUOTA_EXT_MAGIC || ext[24..32] != [0u8; 8] {
            return Err(RbacError::InvalidQuotaRecord);
        }
        let profile_count = le32(&ext[8..12]) as usize;
        let binding_count = le32(&ext[12..16]) as usize;
        let profile_bytes = le32(&ext[16..20]) as usize;
        let binding_bytes = le32(&ext[20..24]) as usize;
        if profile_count > quota::QUOTA_MAX_PROFILES
            || profile_bytes
                != profile_count
                    .checked_mul(quota::QUOTA_PROFILE_WIRE_LEN)
                    .ok_or(RbacError::SectionOutOfBounds)?
            || binding_bytes
                != binding_count
                    .checked_mul(quota::QUOTA_BINDING_WIRE_LEN)
                    .ok_or(RbacError::SectionOutOfBounds)?
        {
            return Err(RbacError::InvalidQuotaRecord);
        }
        let profiles_off = ext_off + quota::QUOTA_EXT_HEADER_LEN;
        let bindings_off = profiles_off
            .checked_add(profile_bytes)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let arena_off = bindings_off
            .checked_add(binding_bytes)
            .ok_or(RbacError::SectionOutOfBounds)?;
        quota_ext = Some((profiles_off, profile_count, bindings_off, binding_count));
        arena_off
    } else {
        s4_end
    };
    let total_expected = s5_off
        .checked_add(s5_len)
        .ok_or(RbacError::SectionOutOfBounds)?;
    if raw.len() != total_expected {
        return Err(RbacError::SectionOutOfBounds);
    }
    let arena = &raw[s5_off..s5_off + s5_len];

    let mut providers = Vec::with_capacity(provider_count as usize);
    for chunk in raw[s0_off..s1_off].chunks_exact(PROVIDER_REC_LEN) {
        let allowed_perm_ceiling = PermMask(le16(&chunk[28..30]));
        if allowed_perm_ceiling.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        let def_len = le16(&chunk[30..32]) as usize;
        let def_off = le32(&chunk[32..36]) as usize;
        let def_end = def_off
            .checked_add(def_len.checked_mul(2).ok_or(RbacError::SectionOutOfBounds)?)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let def_bytes = arena.get(def_off..def_end).ok_or(RbacError::SectionOutOfBounds)?;
        let default_roles = def_bytes.chunks_exact(2).map(le16).collect::<Vec<_>>();
        providers.push(ProviderRecord {
            provider_slot: le16(&chunk[0..2]),
            enabled: chunk[2] != 0,
            crl_fail_closed: chunk[3] != 0,
            provider_domain_hash: {
                let mut hash = [0u8; 16];
                hash.copy_from_slice(&chunk[4..20]);
                hash
            },
            allowed_groups64_ceiling: le64(&chunk[20..28]),
            allowed_perm_ceiling,
            default_roles,
            max_crl_staleness_sec: le32(&chunk[36..40]),
        });
    }
    if providers.windows(2).any(|w| w[0].provider_slot >= w[1].provider_slot) {
        return Err(RbacError::InvalidRecord);
    }

    let mut claim_maps = Vec::with_capacity(claim_count as usize);
    for chunk in raw[s1_off..s2_off].chunks_exact(CLAIM_REC_LEN) {
        claim_maps.push(ClaimMapRecord {
            provider_slot: le16(&chunk[0..2]),
            claim_bit_index: chunk[2],
            role_id: le16(&chunk[4..6]),
            required_mask: le64(&chunk[8..16]),
        });
    }
    if claim_maps.windows(2).any(|w| {
        (w[0].provider_slot, w[0].claim_bit_index, w[0].role_id)
            >= (w[1].provider_slot, w[1].claim_bit_index, w[1].role_id)
    }) {
        return Err(RbacError::InvalidRecord);
    }

    let mut scopes = Vec::with_capacity(scope_count as usize);
    let mut seen_scope_paths: BTreeSet<String> = BTreeSet::new();
    for (index, chunk) in raw[s2_off..s3_off].chunks_exact(SCOPE_REC_LEN).enumerate() {
        let scope_id = le16(&chunk[10..12]);
        if scope_id as usize != index {
            return Err(RbacError::InvalidRecord);
        }
        let parent_scope_id = le16(&chunk[8..10]);
        if (index == 0 && parent_scope_id != 0) || (index > 0 && parent_scope_id as usize >= index)
        {
            return Err(RbacError::InvalidRecord);
        }
        let scope_mode = ScopeMode::from_u8(chunk[12]).ok_or(RbacError::ReservedBitsSet)?;
        let path_off = le32(&chunk[16..20]) as usize;
        let path_len = le16(&chunk[20..22]) as usize;
        let path_end = path_off.checked_add(path_len).ok_or(RbacError::SectionOutOfBounds)?;
        let path_slice = arena.get(path_off..path_end).ok_or(RbacError::SectionOutOfBounds)?;
        let canon_path =
            core::str::from_utf8(path_slice).map_err(|_| RbacError::InvalidRecord)?.to_owned();
        if canon_path.is_empty()
            || canon_path != normalize_scope_path(&canon_path)
            || !seen_scope_paths.insert(canon_path.clone())
        {
            return Err(RbacError::InvalidRecord);
        }
        scopes.push(ScopeRecord {
            scope_id,
            parent_scope_id,
            canon_path,
            path_hash64: le64(&chunk[0..8]),
            scope_mode,
            stateless_epoch: le16(&chunk[14..16]),
            flags: chunk[13],
        });
    }

    let mut scope_role_rules = Vec::with_capacity(rule_count as usize);
    for chunk in raw[s3_off..s4_off].chunks_exact(RULE_REC_LEN) {
        let allow = PermMask(le16(&chunk[4..6]));
        let guard_deny = PermMask(le16(&chunk[6..8]));
        if allow.has_reserved_bits() || guard_deny.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        scope_role_rules.push(ScopeRuleEntry {
            scope_id: le16(&chunk[0..2]),
            role_id: le16(&chunk[2..4]),
            allow,
            guard_deny,
        });
    }
    if scope_role_rules.windows(2).any(|w| {
        ((w[0].scope_id as u32) << 16) | w[0].role_id as u32
            >= ((w[1].scope_id as u32) << 16) | w[1].role_id as u32
    }) {
        return Err(RbacError::InvalidRecord);
    }

    let mut principals = Vec::with_capacity(principal_count as usize);
    for chunk in raw[s4_off..s4_end].chunks_exact(PRINCIPAL_REC_LEN) {
        let roles_word_off = le16(&chunk[20..22]) as usize;
        let roles_off = roles_word_off * 2;
        let roles_len = chunk[22] as usize;
        let overrides_len = chunk[23] as usize;
        let roles_end = roles_off
            .checked_add(roles_len.checked_mul(2).ok_or(RbacError::SectionOutOfBounds)?)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let ov_end = roles_end
            .checked_add(
                overrides_len
                    .checked_mul(USER_OVERRIDE_REC_LEN)
                    .ok_or(RbacError::SectionOutOfBounds)?,
            )
            .ok_or(RbacError::SectionOutOfBounds)?;
        let role_slice = arena.get(roles_off..roles_end).ok_or(RbacError::SectionOutOfBounds)?;
        let ov_slice = arena.get(roles_end..ov_end).ok_or(RbacError::SectionOutOfBounds)?;
        let active_roles = role_slice.chunks_exact(2).map(le16).collect::<Vec<_>>();
        let mut overrides = Vec::with_capacity(overrides_len);
        let mut seen_ov_scopes: BTreeSet<u16> = BTreeSet::new();
        for ob in ov_slice.chunks_exact(USER_OVERRIDE_REC_LEN) {
            let scope_id = le16(&ob[0..2]);
            if !seen_ov_scopes.insert(scope_id) {
                return Err(RbacError::InvalidRecord);
            }
            let allow = PermMask(le16(&ob[2..4]));
            let deny = PermMask(le16(&ob[4..6]));
            if allow.has_reserved_bits() || deny.has_reserved_bits() {
                return Err(RbacError::ReservedBitsSet);
            }
            overrides.push(UserScopeOverride { scope_id, allow, deny });
        }
        principals.push(PrincipalRecord {
            provider_slot: le16(&chunk[0..2]),
            flags: le16(&chunk[2..4]),
            principal_uid: le32(&chunk[4..8]),
            mapped_local_uid: le32(&chunk[8..12]),
            projected_groups64: le64(&chunk[12..20]),
            active_roles,
            overrides,
        });
    }
    if principals.windows(2).any(|w| {
        ((w[0].provider_slot as u64) << 32) | w[0].principal_uid as u64
            >= ((w[1].provider_slot as u64) << 32) | w[1].principal_uid as u64
    }) {
        return Err(RbacError::InvalidRecord);
    }

    let mut quota_policy = QuotaPolicy::default_v1();
    if let Some((profiles_off, profile_count, bindings_off, binding_count)) = quota_ext {
        let mut profiles = Vec::with_capacity(profile_count);
        for index in 0..profile_count {
            let off = profiles_off + index * quota::QUOTA_PROFILE_WIRE_LEN;
            let slice = raw
                .get(off..off + quota::QUOTA_PROFILE_WIRE_LEN)
                .ok_or(RbacError::SectionOutOfBounds)?;
            profiles.push(
                QuotaProfile::decode_le(slice).map_err(|_| RbacError::InvalidQuotaRecord)?,
            );
        }
        let mut bindings = Vec::with_capacity(binding_count);
        for index in 0..binding_count {
            let off = bindings_off + index * quota::QUOTA_BINDING_WIRE_LEN;
            let slice = raw
                .get(off..off + quota::QUOTA_BINDING_WIRE_LEN)
                .ok_or(RbacError::SectionOutOfBounds)?;
            bindings.push(
                QuotaBinding::decode_le(slice).map_err(|_| RbacError::InvalidQuotaRecord)?,
            );
        }
        let candidate = QuotaPolicy { profiles, bindings };
        candidate.validate().map_err(|_| RbacError::InvalidQuotaRecord)?;
        for binding in &candidate.bindings {
            let needs_scope = matches!(
                binding.kind,
                QuotaBindingKind::ScopeGuardrail
                    | QuotaBindingKind::ScopeDefault
                    | QuotaBindingKind::RoleScopeQuota
            ) || (binding.kind == QuotaBindingKind::PrincipalOverride
                && binding.scope_id != quota::QUOTA_INVALID_ID);
            if needs_scope {
                let valid = scopes
                    .get(binding.scope_id as usize)
                    .is_some_and(|scope| scope.scope_id == binding.scope_id);
                if !valid {
                    return Err(RbacError::InvalidQuotaRecord);
                }
            }
        }
        quota_policy = candidate;
    }

    let decoded = DecodedPolicy {
        header: DecodedRbacHeader {
            version,
            issuer_kid,
            flags,
            policy_seq,
            issued_epoch,
            min_valid_epoch,
            anon_perm_ceiling,
            domain_hash,
            provider_count,
            claim_count,
            scope_count,
            rule_count,
            principal_count,
            arena_byte_len,
            body_blake3,
            ed25519_sig,
        },
        providers,
        claim_maps,
        scopes,
        scope_role_rules,
        principals,
    };
    Ok((decoded, quota_policy))
}

/// The domain-separated BLAKE3 body digest.
pub fn body_digest(body: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(RBAC_BODY_DOMAIN);
    hasher.update(body);
    hasher.finalize()
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{DalekEd25519, Ed25519Signer};

    fn empty_tables() -> PolicyTables {
        PolicyTables {
            domain_hash: crypto::cert::hash_auth_domain("acme.r9"),
            anon_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
            providers: alloc::vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: crypto::cert::hash_auth_domain("acme.r9"),
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claim_maps: Vec::new(),
            scopes: alloc::vec![ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_owned(),
                path_hash64: 0x11,
                scope_mode: ScopeMode::LegacyGroups64,
                stateless_epoch: 1,
                flags: 0,
            }],
            scope_role_rules: Vec::new(),
            principals: Vec::new(),
        }
    }

    fn sign_and_decode(tables: &PolicyTables) -> DecodedPolicy {
        let seed = [0x42u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            tables,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 7,
                issued_epoch: 3,
                min_valid_epoch: 1,
            },
        )
        .expect("encode");
        decode_and_verify(&DalekEd25519, &bytes, &tables.domain_hash, 7, |kid| {
            (kid == 1).then_some(pubkey)
        })
        .expect("decode")
    }

    #[test]
    fn roundtrips_header_and_tables() {
        let policy = sign_and_decode(&empty_tables());
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(policy.header.issuer_kid, 1);
        assert_eq!(policy.scopes[0].canon_path, "/");
    }

    #[test]
    fn rejects_tampered_body_and_stale_sequence() {
        let tables = empty_tables();
        let seed = [0x42u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let mut bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 2,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(matches!(
            decode_and_verify(&DalekEd25519, &bytes, &tables.domain_hash, 1, |_| Some(pubkey)),
            Err(RbacError::BodyDigestMismatch)
        ));
        let bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 1,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        assert!(matches!(
            decode_and_verify(&DalekEd25519, &bytes, &tables.domain_hash, 2, |_| Some(pubkey)),
            Err(RbacError::StalePolicySequence)
        ));
    }

    #[test]
    fn evaluates_guardrails_federated_ceiling_and_handle_demotion() {
        let mut tables = empty_tables();
        tables.scopes = alloc::vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_owned(),
                path_hash64: 1,
                scope_mode: ScopeMode::LegacyGroups64,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 1,
                parent_scope_id: 0,
                canon_path: "/n/fossil/jv-tapeout".to_owned(),
                path_hash64: 2,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ];
        tables.scope_role_rules = alloc::vec![
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 0,
                allow: PermMask::WALK
                    .union(PermMask::READ)
                    .union(PermMask::WRITE)
                    .union(PermMask::LEASE_READ)
                    .union(PermMask::LEASE_WRITE),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 1,
                allow: PermMask::EMPTY,
                guard_deny: PermMask::WRITE.union(PermMask::LEASE_WRITE),
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: ANON_ROLE_ID,
                allow: PermMask::READ.union(PermMask::WRITE),
                guard_deny: PermMask::EMPTY,
            },
        ];
        tables.providers[0].allowed_perm_ceiling =
            PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        tables.principals = alloc::vec![PrincipalRecord {
            provider_slot: 0,
            flags: PRIN_FLAG_HAS_EXPLICIT_ROLES,
            principal_uid: 1001,
            mapped_local_uid: 1001,
            projected_groups64: 0,
            active_roles: alloc::vec![0, 1],
            overrides: Vec::new(),
        }];
        let policy = sign_and_decode(&tables);
        let idx = PolicyScopeIndex::new(&policy);
        let ctx = policy.resolve_principal(0, 1001, 0).unwrap();
        let perm = ctx.evaluate_scope(&idx, 1);
        assert!(perm.contains(PermMask::READ));
        assert!(!perm.contains(PermMask::WRITE));
        assert!(!perm.contains(PermMask::STAT)); // ceiling strips it

        let anon = policy.resolve_anonymous();
        let anon_perm = anon.evaluate_scope(&idx, 1);
        assert!(anon_perm.contains(PermMask::READ));
        assert!(!anon_perm.contains(PermMask::WRITE));

        let mut handle = HandlePermit::new(1, PermMask::READ, 7);
        assert_eq!(handle.check(&ctx, &idx, 7), HandleCheck::Current);
        assert_eq!(handle.check(&ctx, &idx, 8), HandleCheck::Revalidated);
        let mut write_handle = HandlePermit::new(1, PermMask::READ.union(PermMask::WRITE), 7);
        assert_eq!(write_handle.check(&ctx, &idx, 8), HandleCheck::Denied);

        let holder = LeaseHolder {
            client_id: 9,
            provider_slot: 0,
            principal_uid: 1001,
            mode: LeaseMode::SharedRead,
        };
        let mut lease_old = policy.clone();
        lease_old.providers[0].allowed_perm_ceiling = PermMask::ALL_V1;
        let mut degraded = lease_old.clone();
        degraded.header.policy_seq = 8;
        degraded.scope_role_rules[0].allow = PermMask::WALK.union(PermMask::WRITE);
        assert_eq!(lease_clients_to_revoke(&lease_old, &degraded, 1, &[holder]), alloc::vec![9]);
    }

    #[test]
    fn walk_transitions_follow_the_scope_trie() {
        let mut tables = empty_tables();
        tables.scopes.push(ScopeRecord {
            scope_id: 1,
            parent_scope_id: 0,
            canon_path: "/n/fossil/jv-tapeout".to_owned(),
            path_hash64: 2,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 4,
            flags: 0,
        });
        tables.scopes.push(ScopeRecord {
            scope_id: 2,
            parent_scope_id: 1,
            canon_path: "/n/fossil/jv-tapeout/frozen-gds".to_owned(),
            path_hash64: 3,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 4,
            flags: 0,
        });
        let policy = sign_and_decode(&tables);
        let idx = PolicyScopeIndex::new(&policy);
        assert_eq!(resolve_child_scope_on_walk(&idx, 0, b"etc"), 0);
        assert_eq!(resolve_child_scope_on_walk(&idx, 0, b"jv-tapeout"), 1);
        assert_eq!(resolve_child_scope_on_walk(&idx, 1, b"frozen-gds"), 2);
        assert!(stateless_cap_epoch_current(&policy, 2, 4));
        assert!(!stateless_cap_epoch_current(&policy, 2, 3));
    }

    #[test]
    fn walk_dotdot_and_attach_normalization_cannot_bypass_scopes() {
        let mut tables = empty_tables();
        tables.scopes.push(ScopeRecord {
            scope_id: 1,
            parent_scope_id: 0,
            canon_path: "/pub".to_owned(),
            path_hash64: 2,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        });
        tables.scopes.push(ScopeRecord {
            scope_id: 2,
            parent_scope_id: 0,
            canon_path: "/secret".to_owned(),
            path_hash64: 3,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        });
        tables.scope_role_rules = alloc::vec![
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 0,
                allow: PermMask::WALK,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 1,
                role_id: 0,
                allow: PermMask::WALK.union(PermMask::READ),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 2,
                role_id: 0,
                allow: PermMask::EMPTY,
                guard_deny: PermMask::WALK.union(PermMask::READ),
            },
        ];
        let policy = sign_and_decode(&tables);
        let idx = PolicyScopeIndex::new(&policy);

        let pub_scope = resolve_child_scope_on_walk(&idx, 0, b"pub");
        assert_eq!(pub_scope, 1);
        let back_to_root = resolve_child_scope_on_walk(&idx, pub_scope, b"..");
        assert_eq!(back_to_root, 0, "walking '..' from /pub must step back to /");
        let into_secret = resolve_child_scope_on_walk(&idx, back_to_root, b"secret");
        assert_eq!(into_secret, 2, "walking /pub/../secret must land in /secret scope");
        assert_eq!(resolve_child_scope_on_walk(&idx, 1, b"."), 1);
        assert_eq!(resolve_child_scope_on_walk(&idx, 0, b"pub/../secret"), 2);

        assert_eq!(policy.scope_by_path("/secret/").map(|s| s.scope_id), Some(2));
        assert_eq!(policy.scope_by_path("//secret").map(|s| s.scope_id), Some(2));
        assert_eq!(policy.scope_by_path("/pub/../secret").map(|s| s.scope_id), Some(2));
        assert_eq!(policy.scope_by_path("/secret/subdir/file").map(|s| s.scope_id), Some(2));
    }

    #[test]
    fn native_odd_uids_do_not_collide_and_transient_federated_uids_stay_partitioned() {
        let domain = crypto::cert::hash_auth_domain("acme.r9");
        assert_eq!(derive_federated_local_uid(&domain, 0, 1), 1);
        assert_eq!(derive_federated_local_uid(&domain, 0, 1001), 1001);
        assert_eq!(derive_federated_local_uid(&domain, 0, 1003), 1003);
        assert_ne!(
            derive_federated_local_uid(&domain, 0, 1001),
            derive_federated_local_uid(&domain, 0, 1000)
        );

        let mut tables = empty_tables();
        tables.providers.push(ProviderRecord {
            provider_slot: 1,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: crypto::cert::hash_auth_domain("partner.r9"),
            allowed_groups64_ceiling: 0x01,
            allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ),
            default_roles: alloc::vec![0],
            max_crl_staleness_sec: 300,
        });
        let policy = sign_and_decode(&tables);
        let transient = policy.resolve_principal(1, 1001, 0).expect("transient federated");
        assert_ne!(transient.mapped_local_uid & FEDERATED_UID_HIGH_BIT, 0);
        assert_ne!(transient.mapped_local_uid, ANON_UID);
        assert_ne!(transient.mapped_local_uid, 1001);
    }

    #[test]
    fn dropped_default_roles_claim_ceiling_disabled_provider_and_claim_leases_enforce() {
        let mut tables = empty_tables();
        tables.providers.push(ProviderRecord {
            provider_slot: 1,
            enabled: true,
            crl_fail_closed: true,
            provider_domain_hash: crypto::cert::hash_auth_domain("partner.r9"),
            allowed_groups64_ceiling: 0x01,
            allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::LEASE_READ),
            default_roles: alloc::vec![0],
            max_crl_staleness_sec: 300,
        });
        tables.claim_maps = alloc::vec![
            ClaimMapRecord {
                provider_slot: 1,
                claim_bit_index: 0,
                required_mask: 0x01,
                role_id: 2,
            },
            ClaimMapRecord {
                provider_slot: 1,
                claim_bit_index: 1,
                required_mask: 0x02,
                role_id: 1,
            },
        ];
        tables.scope_role_rules = alloc::vec![
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 0,
                allow: PermMask::WALK.union(PermMask::READ),
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 1,
                allow: PermMask::WRITE,
                guard_deny: PermMask::EMPTY,
            },
            ScopeRuleEntry {
                scope_id: 0,
                role_id: 2,
                allow: PermMask::READ.union(PermMask::LEASE_READ),
                guard_deny: PermMask::EMPTY,
            },
        ];
        tables.principals = alloc::vec![PrincipalRecord {
            provider_slot: 1,
            flags: PRIN_FLAG_HAS_DROP_ROLES,
            principal_uid: 2001,
            mapped_local_uid: FEDERATED_UID_HIGH_BIT | 2001,
            projected_groups64: 0x0F,
            active_roles: Vec::new(),
            overrides: Vec::new(),
        }];
        let policy = sign_and_decode(&tables);
        let idx = PolicyScopeIndex::new(&policy);

        // Explicit role drops take precedence over provider defaults.
        let dropped = policy.resolve_principal(1, 2001, 0x03).unwrap();
        assert_eq!(dropped.evaluate_scope(&idx, 0), PermMask::EMPTY);
        assert_eq!(dropped.projected_groups64, 0x01);

        // The provider ceiling also applies to guests with claim-mapped roles.
        let guest = policy.resolve_principal(1, 3001, 0x03).unwrap();
        let guest_perm = guest.evaluate_scope(&idx, 0);
        assert!(guest_perm.contains(PermMask::READ.union(PermMask::LEASE_READ)));
        assert!(!guest_perm.contains(PermMask::WRITE));

        // Disabling a provider also revokes leases granted through claims.
        let mut disabled_tables = tables.clone();
        disabled_tables.providers[1].enabled = false;
        let disabled = sign_and_decode(&disabled_tables);
        let defed = disabled.resolve_principal(1, 2001, 0x03).unwrap();
        assert_eq!(defed.projected_groups64, 0);
        assert!(defed.active_roles().is_empty());

        let holder = LeaseHolder {
            client_id: 77,
            provider_slot: 1,
            principal_uid: 3001,
            mode: LeaseMode::SharedRead,
        };
        assert_eq!(lease_clients_to_revoke(&policy, &disabled, 0, &[holder]), alloc::vec![77]);
    }

    #[test]
    fn decode_and_verify_rejects_self_parent_scope_and_unnormalized_paths() {
        let seed = [0x42u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let params = SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 7,
            issued_epoch: 3,
            min_valid_epoch: 1,
        };

        let mut cyc = empty_tables();
        cyc.scopes.push(ScopeRecord {
            scope_id: 1,
            parent_scope_id: 1,
            canon_path: "/cycle".to_owned(),
            path_hash64: 99,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        });
        if let Ok(bytes) = encode_signed_policy(&DalekEd25519, &seed, &cyc, &params) {
            assert!(
                decode_and_verify(&DalekEd25519, &bytes, &cyc.domain_hash, 7, |_| Some(pubkey))
                    .is_err()
            );
        }

        let mut unnorm = empty_tables();
        unnorm.scopes.push(ScopeRecord {
            scope_id: 1,
            parent_scope_id: 0,
            canon_path: "/trailing/".to_owned(),
            path_hash64: 100,
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        });
        if let Ok(bytes) = encode_signed_policy(&DalekEd25519, &seed, &unnorm, &params) {
            assert!(
                decode_and_verify(&DalekEd25519, &bytes, &unnorm.domain_hash, 7, |_| Some(pubkey))
                    .is_err()
            );
        }
    }
}
