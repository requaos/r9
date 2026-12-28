//! Canonical unified full-width RBAC evaluator, `R9RBAC\0\0` image, and
//! membership/directory/quota views.
//!
//! One policy format serves membership, role/scope authorization, federation,
//! directory labels, and quotas. Older RBAC formats and quota-extension
//! encodings are deliberately unreadable (see negative tests).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod membership;
pub mod quota;
pub mod wire;

mod codec;

pub use codec::{body_digest, decode_and_verify, encode_signed_policy};
pub use quota::{
    EffectivePermission, OwnerKind, QuotaBinding, QuotaBindingKind, QuotaError, QuotaOwnerKey,
    QuotaPolicy, QuotaProfile, QuotaProfileId, parse_qos_class, parse_quantity,
};
pub use wire::{
    CLAIM_REC_LEN, CUMULATIVE_SET_LIMITS, GROUP_LIMITS, HEADER_LEN as RBAC_HEADER_LEN,
    MAGIC as RBAC_MAGIC, MAX_ARENA_BYTES, MAX_IMAGE_BYTES, MAX_QUOTA_PROFILES,
    MAX_REFERENCED_BYTES, PRINCIPAL_REC_LEN, PROJECTION_REC_LEN, PROVIDER_REC_LEN,
    QUOTA_BINDING_REC_LEN, QUOTA_PROFILE_REC_LEN, RULE_REC_LEN, SCOPE_REC_LEN,
    SIG_LABEL as RBAC_SIG_DOMAIN, BODY_LABEL as RBAC_BODY_DOMAIN, USER_OVERRIDE_REC_LEN,
};

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crypto::identity::{Domain, Gid, IssuerId, Principal, Uid, VerifiedCredential};
use ds::idset64::IdSet64;

use wire::ANON_FLAG_HAS_ROLE;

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

/// The policy refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RbacError {
    TruncatedHeader,
    BadMagicOrVersion,
    ReservedBitsSet,
    DomainHashMismatch,
    IssuerMismatch,
    StalePolicySequence,
    StalePolicyEpoch,
    BodyDigestMismatch,
    InvalidSignature,
    SectionOutOfBounds,
    UntrustedOrDisabledProvider,
    InvalidRecord,
    InvalidDirectory,
    Collision,
    InvalidQuotaRecord,
    Limit,
    Allocation,
    Set(ds::idset64::Error),
}

impl fmt::Display for RbacError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// How a path scope resolves authorization.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum ScopeMode {
    #[default]
    PosixGroupSet = 0,
    ExplicitAcl = 1,
    IntersectPosix9P = 2,
}

impl ScopeMode {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::PosixGroupSet),
            1 => Some(Self::ExplicitAcl),
            2 => Some(Self::IntersectPosix9P),
            _ => None,
        }
    }
}

fn set_eq(a: &IdSet64, b: &IdSet64) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

struct SetDebug<'a>(&'a IdSet64);

impl fmt::Debug for SetDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter()).finish()
    }
}

/// A serving/foreign provider's hard ceiling and defaults.
#[derive(Clone)]
pub struct ProviderRecord {
    pub provider_slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub provider_domain_hash: [u8; 16],
    pub group_ceiling: IdSet64,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<u16>,
    pub max_crl_staleness_sec: u32,
}

impl fmt::Debug for ProviderRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRecord")
            .field("provider_slot", &self.provider_slot)
            .field("enabled", &self.enabled)
            .field("crl_fail_closed", &self.crl_fail_closed)
            .field("provider_domain_hash", &self.provider_domain_hash)
            .field("group_ceiling", &SetDebug(&self.group_ceiling))
            .field("allowed_perm_ceiling", &self.allowed_perm_ceiling)
            .field("default_roles", &self.default_roles)
            .field("max_crl_staleness_sec", &self.max_crl_staleness_sec)
            .finish()
    }
}

impl PartialEq for ProviderRecord {
    fn eq(&self, other: &Self) -> bool {
        self.provider_slot == other.provider_slot
            && self.enabled == other.enabled
            && self.crl_fail_closed == other.crl_fail_closed
            && self.provider_domain_hash == other.provider_domain_hash
            && set_eq(&self.group_ceiling, &other.group_ceiling)
            && self.allowed_perm_ceiling == other.allowed_perm_ceiling
            && self.default_roles == other.default_roles
            && self.max_crl_staleness_sec == other.max_crl_staleness_sec
    }
}
impl Eq for ProviderRecord {}

/// A group-to-role claim: `gid` plus required group set.
#[derive(Clone)]
pub struct ClaimRecord {
    pub provider_slot: u16,
    pub role_id: u16,
    pub gid: Gid,
    pub required: IdSet64,
}

impl fmt::Debug for ClaimRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaimRecord")
            .field("provider_slot", &self.provider_slot)
            .field("role_id", &self.role_id)
            .field("gid", &self.gid)
            .field("required", &SetDebug(&self.required))
            .finish()
    }
}

impl PartialEq for ClaimRecord {
    fn eq(&self, other: &Self) -> bool {
        self.provider_slot == other.provider_slot
            && self.role_id == other.role_id
            && self.gid == other.gid
            && set_eq(&self.required, &other.required)
    }
}
impl Eq for ClaimRecord {}

/// A path scope and its epoch.
#[derive(Clone, Debug, Eq, PartialEq)]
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

/// Explicit principal mapping and pre-resolved roles.
#[derive(Clone)]
pub struct PrincipalRecord {
    pub provider_slot: u16,
    pub flags: u16,
    pub uid: Uid,
    pub mapped_uid: Uid,
    pub projected_groups: IdSet64,
    pub active_roles: Vec<u16>,
    pub overrides: Vec<UserScopeOverride>,
}

impl fmt::Debug for PrincipalRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrincipalRecord")
            .field("provider_slot", &self.provider_slot)
            .field("flags", &self.flags)
            .field("uid", &self.uid)
            .field("mapped_uid", &self.mapped_uid)
            .field("projected_groups", &SetDebug(&self.projected_groups))
            .field("active_roles", &self.active_roles)
            .field("overrides", &self.overrides)
            .finish()
    }
}

impl PartialEq for PrincipalRecord {
    fn eq(&self, other: &Self) -> bool {
        self.provider_slot == other.provider_slot
            && self.flags == other.flags
            && self.uid == other.uid
            && self.mapped_uid == other.mapped_uid
            && set_eq(&self.projected_groups, &other.projected_groups)
            && self.active_roles == other.active_roles
            && self.overrides == other.overrides
    }
}
impl Eq for PrincipalRecord {}

/// A foreign origin-GID to serving-GID projection.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ProjectionRecord {
    pub provider_slot: u16,
    pub origin_gid: Gid,
    pub serving_gid: Gid,
}

pub const PRIN_FLAG_HAS_EXPLICIT_ROLES: u16 = wire::PRIN_FLAG_HAS_EXPLICIT_ROLES;
pub const PRIN_FLAG_HAS_DROP_ROLES: u16 = wire::PRIN_FLAG_HAS_DROP_ROLES;

/// The decoded signed header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedRbacHeader {
    pub issuer_kid: u16,
    pub flags: u32,
    pub policy_seq: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
    pub anon_perm_ceiling: PermMask,
    pub anon_flags: u16,
    pub anon_role_id: Option<u16>,
    pub domain_hash: [u8; 16],
    pub provider_count: u32,
    pub claim_count: u32,
    pub scope_count: u32,
    pub rule_count: u32,
    pub principal_count: u32,
    pub projection_count: u32,
    pub quota_profile_count: u32,
    pub quota_binding_count: u32,
    pub arena_byte_len: u32,
    pub issuer_id: IssuerId,
    pub body_blake3: [u8; 32],
    pub ed25519_sig: [u8; 64],
}

impl DecodedRbacHeader {
    pub const fn anon_has_role(&self) -> bool {
        self.anon_flags & ANON_FLAG_HAS_ROLE != 0
    }
}

/// Parsed signed directory labels bound into the arena.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryLabels {
    pub sequence: u64,
    pub digest: [u8; 32],
    /// User labels in PrincipalTable row order.
    pub user_labels: Vec<String>,
    /// Group labels in strictly increasing GID order.
    pub group_labels: Vec<(Gid, String)>,
    pub block_len: usize,
}

/// The unsigned policy tables plus default/custom quota policy.
#[derive(Clone)]
pub struct PolicyTables {
    pub domain_hash: [u8; 16],
    pub anon_perm_ceiling: PermMask,
    pub anon_role: Option<u16>,
    pub providers: Vec<ProviderRecord>,
    pub claims: Vec<ClaimRecord>,
    pub scopes: Vec<ScopeRecord>,
    pub scope_role_rules: Vec<ScopeRuleEntry>,
    pub principals: Vec<PrincipalRecord>,
    pub projections: Vec<ProjectionRecord>,
    pub quota: QuotaPolicy,
}

impl fmt::Debug for PolicyTables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PolicyTables")
            .field("domain_hash", &self.domain_hash)
            .field("anon_perm_ceiling", &self.anon_perm_ceiling)
            .field("anon_role", &self.anon_role)
            .field("providers", &self.providers)
            .field("claims", &self.claims)
            .field("scopes", &self.scopes)
            .field("scope_role_rules", &self.scope_role_rules)
            .field("principals", &self.principals)
            .field("projections", &self.projections)
            .field("quota", &self.quota)
            .finish()
    }
}

impl PartialEq for PolicyTables {
    fn eq(&self, other: &Self) -> bool {
        self.domain_hash == other.domain_hash
            && self.anon_perm_ceiling == other.anon_perm_ceiling
            && self.anon_role == other.anon_role
            && self.providers == other.providers
            && self.claims == other.claims
            && self.scopes == other.scopes
            && self.scope_role_rules == other.scope_role_rules
            && self.principals == other.principals
            && self.projections == other.projections
            && self.quota == other.quota
    }
}
impl Eq for PolicyTables {}

/// A verified unified policy image with membership, directory, role/scope, and quota views.
#[derive(Clone)]
pub struct DecodedPolicy {
    pub header: DecodedRbacHeader,
    pub providers: Vec<ProviderRecord>,
    pub claims: Vec<ClaimRecord>,
    pub scopes: Vec<ScopeRecord>,
    pub scope_role_rules: Vec<ScopeRuleEntry>,
    pub principals: Vec<PrincipalRecord>,
    pub projections: Vec<ProjectionRecord>,
    pub quota: QuotaPolicy,
    pub directory: DirectoryLabels,
}

impl fmt::Debug for DecodedPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedPolicy")
            .field("header", &self.header)
            .field("providers", &self.providers)
            .field("claims", &self.claims)
            .field("scopes", &self.scopes)
            .field("scope_role_rules", &self.scope_role_rules)
            .field("principals", &self.principals)
            .field("projections", &self.projections)
            .field("quota", &self.quota)
            .field("directory", &self.directory)
            .finish()
    }
}

impl PartialEq for DecodedPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.header == other.header
            && self.providers == other.providers
            && self.claims == other.claims
            && self.scopes == other.scopes
            && self.scope_role_rules == other.scope_role_rules
            && self.principals == other.principals
            && self.projections == other.projections
            && self.quota == other.quota
            && self.directory == other.directory
    }
}
impl Eq for DecodedPolicy {}

impl DecodedPolicy {
    pub fn domain(&self) -> Domain {
        Domain(self.header.domain_hash)
    }

    pub fn sequence(&self) -> u64 {
        self.header.policy_seq
    }

    pub fn provider(&self, slot: u16) -> Option<&ProviderRecord> {
        self.providers.binary_search_by_key(&slot, |p| p.provider_slot).ok().map(|i| &self.providers[i])
    }

    pub fn principal(&self, slot: u16, uid: Uid) -> Option<&PrincipalRecord> {
        self.principals
            .binary_search_by_key(&(slot, uid.get()), |p| (p.provider_slot, p.uid.get()))
            .ok()
            .map(|i| &self.principals[i])
    }

    pub fn group_id(&self, domain: Domain, name: &str) -> Option<Gid> {
        if domain != self.domain() {
            return None;
        }
        self.directory
            .group_labels
            .iter()
            .find(|(_, label)| label == name)
            .map(|(gid, _)| *gid)
    }

    pub fn user_name(&self, mapped_uid: Uid) -> Option<&str> {
        let index = self.principals.iter().position(|p| p.mapped_uid == mapped_uid)?;
        self.directory.user_labels.get(index).map(String::as_str)
    }

    pub fn scope_by_path(&self, path: &str) -> Option<&ScopeRecord> {
        let norm = normalize_scope_path(path);
        self.scopes
            .iter()
            .filter(|s| {
                if norm.starts_with("svc://") != s.canon_path.starts_with("svc://") {
                    return false;
                }
                s.canon_path == norm
                    || s.canon_path == "/"
                    || (norm.starts_with(&s.canon_path)
                        && norm.as_bytes().get(s.canon_path.len()) == Some(&b'/'))
            })
            .max_by_key(|s| s.canon_path.len())
    }

    pub fn tables(&self) -> PolicyTables {
        PolicyTables {
            domain_hash: self.header.domain_hash,
            anon_perm_ceiling: self.header.anon_perm_ceiling,
            anon_role: self.header.anon_role_id,
            providers: self.providers.clone(),
            claims: self.claims.clone(),
            scopes: self.scopes.clone(),
            scope_role_rules: self.scope_role_rules.clone(),
            principals: self.principals.clone(),
            projections: self.projections.clone(),
            quota: self.quota.clone(),
        }
    }

    /// Resolves the effective permission mask for a recorded principal.
    pub fn eval_principal_perm(&self, p: &PrincipalRecord, scope_id: u16) -> PermMask {
        let ceiling = self.provider(p.provider_slot).map_or(PermMask::EMPTY, |provider| {
            if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY }
        });
        self.eval_roles_scope(&p.active_roles, &p.overrides, scope_id, ceiling)
    }

    fn effective_groups(
        &self,
        provider: &ProviderRecord,
        principal: &PrincipalRecord,
        granted_groups: &IdSet64,
    ) -> Option<IdSet64> {
        let allowed = provider.group_ceiling.intersection(&principal.projected_groups);
        if provider.provider_slot == 0 {
            return Some(granted_groups.intersection(&allowed));
        }
        let mut ids = Vec::new();
        let start = self.projections.partition_point(|p| p.provider_slot < provider.provider_slot);
        for projection in self.projections[start..]
            .iter()
            .take_while(|p| p.provider_slot == provider.provider_slot)
        {
            if granted_groups.contains(projection.origin_gid.0)
                && allowed.contains(projection.serving_gid.0)
            {
                ids.try_reserve(1).ok()?;
                ids.push(projection.serving_gid.0);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        IdSet64::from_sorted_unique(&ids).ok()
    }

    /// Canonical membership resolution for a verified origin user.
    pub fn resolve_user_groups(
        &self,
        provider_slot: u16,
        origin: Domain,
        uid: Uid,
        granted_groups: &IdSet64,
    ) -> Result<(Uid, IdSet64), membership::Error> {
        let provider = self.provider(provider_slot).ok_or(membership::Error::ProviderDenied)?;
        if !provider.enabled || Domain(provider.provider_domain_hash) != origin {
            return Err(membership::Error::ProviderDenied);
        }
        let principal = self.principal(provider_slot, uid).ok_or(membership::Error::Unmapped)?;
        let groups =
            self.effective_groups(provider, principal, granted_groups).ok_or(membership::Error::Allocation)?;
        Ok((principal.mapped_uid, groups))
    }

    /// Resolves a recorded principal with full-width effective serving groups.
    ///
    /// A principal absent from `PrincipalTable` is denied; there is no transient
    /// or hash-derived principal.
    pub fn resolve_principal(
        &self,
        provider_slot: u16,
        uid: Uid,
        granted_groups: &IdSet64,
    ) -> Option<ResolvedPrincipalCtx> {
        let provider = self.provider(provider_slot)?;
        let principal = self.principal(provider_slot, uid)?;
        let owner = if provider_slot == 0 {
            QuotaOwnerKey::domain_member(uid)
        } else {
            QuotaOwnerKey::federated(provider_slot, uid)
        };
        if !provider.enabled {
            return Some(ResolvedPrincipalCtx::new(
                self.header.policy_seq,
                owner,
                Some(principal.mapped_uid),
                IdSet64::new(),
                PermMask::EMPTY,
                Vec::new(),
                Vec::new(),
            ));
        }
        let effective_groups = self.effective_groups(provider, principal, granted_groups)?;
        let has_dropped_roles = principal.flags & PRIN_FLAG_HAS_DROP_ROLES != 0;
        let mut roles: BTreeSet<u16> = BTreeSet::new();
        if !has_dropped_roles {
            roles.extend(provider.default_roles.iter().copied());
            for claim in &self.claims {
                if claim.provider_slot == provider_slot
                    && effective_groups.contains(claim.gid.0)
                    && claim.required.iter().all(|id| effective_groups.contains(id))
                {
                    roles.insert(claim.role_id);
                }
            }
        }
        roles.extend(principal.active_roles.iter().copied());
        let ceiling = provider.allowed_perm_ceiling;
        let overrides = principal.overrides.clone();
        Some(ResolvedPrincipalCtx::new(
            self.header.policy_seq,
            owner,
            Some(principal.mapped_uid),
            effective_groups,
            ceiling,
            roles.into_iter().collect(),
            overrides,
        ))
    }

    /// Resolves a verified user credential against its explicit provider slot.
    pub fn resolve_credential(
        &self,
        provider_slot: u16,
        credential: &VerifiedCredential<'_>,
    ) -> Result<(Uid, IdSet64), membership::Error> {
        let Principal::User(origin, uid) = credential.principal() else {
            return Err(membership::Error::NotUser);
        };
        self.resolve_user_groups(provider_slot, origin, uid, credential.granted_groups())
    }

    /// Resolves permission and full quota together.
    pub fn effective_permission(
        &self,
        ctx: &ResolvedPrincipalCtx,
        scope_id: u16,
    ) -> Result<EffectivePermission, QuotaError> {
        self.quota.effective_permission(self, ctx, scope_id)
    }

    pub fn effective_quota(
        &self,
        ctx: &ResolvedPrincipalCtx,
        scope_id: u16,
    ) -> Result<QuotaProfile, QuotaError> {
        self.quota.effective_quota(self, ctx, scope_id)
    }

    /// Resolves the explicit anonymous Tier-0 context.
    pub fn resolve_anonymous(&self) -> ResolvedPrincipalCtx {
        let roles = self.header.anon_role_id.into_iter().collect();
        ResolvedPrincipalCtx::new(
            self.header.policy_seq,
            QuotaOwnerKey::anonymous(),
            None,
            IdSet64::new(),
            self.header.anon_perm_ceiling,
            roles,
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
            if let Ok(index) = self
                .scope_role_rules
                .binary_search_by_key(&(scope_id, role), |r| (r.scope_id, r.role_id))
            {
                let rule = &self.scope_role_rules[index];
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

    fn resolve_lease_holder(&self, slot: u16, uid: Uid) -> Option<ResolvedPrincipalCtx> {
        let provider = self.provider(slot)?;
        let principal = self.principal(slot, uid)?;
        let owner = if slot == 0 {
            QuotaOwnerKey::domain_member(uid)
        } else {
            QuotaOwnerKey::federated(slot, uid)
        };
        if !provider.enabled {
            return Some(ResolvedPrincipalCtx::new(
                self.header.policy_seq,
                owner,
                Some(principal.mapped_uid),
                IdSet64::new(),
                PermMask::EMPTY,
                Vec::new(),
                Vec::new(),
            ));
        }
        let has_dropped_roles = principal.flags & PRIN_FLAG_HAS_DROP_ROLES != 0;
        let mut roles: BTreeSet<u16> = BTreeSet::new();
        if !has_dropped_roles {
            roles.extend(provider.default_roles.iter().copied());
            // Audit conservatively for any claim the provider can activate.
            for claim in &self.claims {
                if claim.provider_slot == slot {
                    roles.insert(claim.role_id);
                }
            }
        }
        roles.extend(principal.active_roles.iter().copied());
        Some(ResolvedPrincipalCtx::new(
            self.header.policy_seq,
            owner,
            Some(principal.mapped_uid),
            IdSet64::new(),
            provider.allowed_perm_ceiling,
            roles.into_iter().collect(),
            principal.overrides.clone(),
        ))
    }
}

/// A pre-resolved principal context, cached under `validated_policy_seq`.
pub struct ResolvedPrincipalCtx {
    pub validated_policy_seq: u64,
    pub owner: QuotaOwnerKey,
    pub mapped_uid: Option<Uid>,
    pub effective_groups: IdSet64,
    pub perm_ceiling: PermMask,
    pub inline_roles: [u16; 16],
    pub role_count: u32,
    pub spill_roles: Vec<u16>,
    pub overrides: Vec<UserScopeOverride>,
}

impl fmt::Debug for ResolvedPrincipalCtx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedPrincipalCtx")
            .field("validated_policy_seq", &self.validated_policy_seq)
            .field("owner", &self.owner)
            .field("mapped_uid", &self.mapped_uid)
            .field("effective_groups_len", &self.effective_groups.len())
            .field("perm_ceiling", &self.perm_ceiling)
            .field("active_roles", &self.active_roles())
            .finish()
    }
}

impl Clone for ResolvedPrincipalCtx {
    fn clone(&self) -> Self {
        Self {
            validated_policy_seq: self.validated_policy_seq,
            owner: self.owner,
            mapped_uid: self.mapped_uid,
            effective_groups: self.effective_groups.clone(),
            perm_ceiling: self.perm_ceiling,
            inline_roles: self.inline_roles,
            role_count: self.role_count,
            spill_roles: self.spill_roles.clone(),
            overrides: self.overrides.clone(),
        }
    }
}

impl ResolvedPrincipalCtx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        validated_policy_seq: u64,
        owner: QuotaOwnerKey,
        mapped_uid: Option<Uid>,
        effective_groups: IdSet64,
        perm_ceiling: PermMask,
        roles: Vec<u16>,
        overrides: Vec<UserScopeOverride>,
    ) -> Self {
        let count = roles.len();
        let mut inline = [0u16; 16];
        let mut spill = Vec::new();
        if count <= inline.len() {
            inline[..count].copy_from_slice(&roles);
        } else {
            spill = roles;
        }
        Self {
            validated_policy_seq,
            owner,
            mapped_uid,
            effective_groups,
            perm_ceiling,
            inline_roles: inline,
            role_count: count as u32,
            spill_roles: spill,
            overrides,
        }
    }

    #[inline]
    pub fn active_roles(&self) -> &[u16] {
        if self.spill_roles.is_empty() {
            &self.inline_roles[..(self.role_count as usize).min(16)]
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
            return self
                .policy
                .scopes
                .get(parent_scope_id as usize)
                .map(|s| s.parent_scope_id);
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
        self.policy
            .scope_role_rules
            .binary_search_by_key(&(scope_id, role_id), |r| (r.scope_id, r.role_id))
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
    Current,
    Revalidated,
    Denied,
}

/// The per-handle RBAC fields stored in a stateful handle slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct HandlePermit {
    pub scope_id: u16,
    pub open_req_perms: PermMask,
    pub validated_policy_seq: u64,
    pub quota: QuotaProfile,
}

impl HandlePermit {
    pub fn new(scope_id: u16, open_req_perms: PermMask, policy_seq: u64) -> Self {
        Self {
            scope_id,
            open_req_perms,
            validated_policy_seq: policy_seq,
            quota: QuotaProfile::unlimited(),
        }
    }

    pub fn new_effective(
        scope_id: u16,
        open_req_perms: PermMask,
        policy_seq: u64,
        quota: QuotaProfile,
    ) -> Self {
        Self { scope_id, open_req_perms, validated_policy_seq: policy_seq, quota }
    }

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

    /// Quota-aware live fencing with a full-width `u64` policy generation and
    /// full quota identity (not a profile-ID sentinel).
    pub fn check_effective(
        &mut self,
        effective: EffectivePermission,
        active_policy_seq: u64,
    ) -> HandleCheck {
        if self.validated_policy_seq == active_policy_seq && self.quota == effective.quota {
            return HandleCheck::Current;
        }
        if effective.perm_mask.contains(self.open_req_perms) {
            self.validated_policy_seq = active_policy_seq;
            self.quota = effective.quota;
            HandleCheck::Revalidated
        } else {
            HandleCheck::Denied
        }
    }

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

/// Full-width lease audit holder.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LeaseHolder {
    pub client_id: u64,
    pub provider_slot: u16,
    pub uid: Uid,
    pub mode: LeaseMode,
}

/// The clients a bounded lease-audit pass must evict after a policy swap.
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
        let Some(old_ctx) = old.resolve_lease_holder(holder.provider_slot, holder.uid) else {
            continue;
        };
        if !old_ctx.evaluate_scope(&old_idx, scope_id).contains(needed) {
            continue;
        }
        let still_ok = new
            .resolve_lease_holder(holder.provider_slot, holder.uid)
            .is_some_and(|new_ctx| new_ctx.evaluate_scope(&new_idx, scope_id).contains(needed));
        if !still_ok {
            out.insert(holder.client_id);
        }
    }
    out.into_iter().collect()
}

/// Whether a scope epoch is still current for the exact verified domain/scope.
pub fn stateless_cap_epoch_current(
    policy: &DecodedPolicy,
    domain: Domain,
    scope_id: u16,
    epoch: u16,
) -> bool {
    policy.domain() == domain
        && policy.scopes.get(scope_id as usize).is_some_and(|scope| {
            scope.scope_id == scope_id && scope.stateless_epoch == epoch
        })
}

/// Serialization refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SerializeError {
    TableCountOverflow(&'static str),
    ArenaOffsetOverflow,
    ReservedBitsSet,
    DuplicateSectionKey,
    InvalidRecord,
    InvalidDirectory,
    InvalidQuotaRecord,
    Limit,
    Allocation,
    UntrustedPolicy,
}

impl fmt::Display for SerializeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TableCountOverflow(table) => write!(f, "{table} count overflow"),
            Self::ArenaOffsetOverflow => write!(f, "IndexArena offset overflow"),
            Self::ReservedBitsSet => write!(f, "reserved bits set"),
            Self::DuplicateSectionKey => write!(f, "duplicate sorted table key"),
            Self::InvalidRecord => write!(f, "invalid policy record"),
            Self::InvalidDirectory => write!(f, "invalid or unbound directory labels"),
            Self::InvalidQuotaRecord => write!(f, "invalid quota policy record"),
            Self::Limit => write!(f, "policy exceeds canonical size budget"),
            Self::Allocation => write!(f, "allocation failed"),
            Self::UntrustedPolicy => write!(f, "signing pin does not match policy directory"),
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
