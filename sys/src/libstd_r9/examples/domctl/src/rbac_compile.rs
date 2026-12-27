//! Nix RBAC model extraction, Kahn DAG folding, scope-tree folding and
//! per-scope `stateless_epoch` differ.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crypto::cert::hash_auth_domain;
use crypto::identity::RootPin;
use crypto::mac::Blake3;
use r9_rbac::membership::{self, PolicyLimits, writer};
use r9_rbac::{
    ANON_ROLE_ID, ANON_UID, ClaimMapRecord, PermMask, PrincipalRecord, ProviderRecord,
    QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId, ScopeMode,
    ScopeRecord, ScopeRuleEntry, UserScopeOverride, parse_qos_class, parse_quantity,
};
use rnix::ast::{self, HasEntry};
use rowan::ast::AstNode;

use crate::rbac_cst::{attr_segment_text, decode_simple_nix_str, parse_checked, root_attrset};
use crate::rbac_wire::DecodedPolicySnapshot;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CompileError {
    Cst(String),
    UnknownGroup64(String),
    Group64BitOutOfRange { name: String, bit: u64 },
    UnknownPermFlag(String),
    UnknownRoleReference { context: String, role: String },
    UnknownProviderReference(String),
    InvalidPrincipalSpec(String),
    InvalidHexValue { field: String, value: String },
    ProviderSlotZeroReserved(String),
    DuplicateProviderSlot(u16),
    CyclicRoleHierarchy(Vec<String>),
    TooManyRoles(usize),
    TooManyScopes(usize),
    InvalidQuotaProfile(String),
    UnknownQuotaProfile(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cst(e) => write!(f, "{e}"),
            Self::UnknownGroup64(group) => write!(f, "unknown groups64 identifier `{group}`"),
            Self::Group64BitOutOfRange { name, bit } => {
                write!(f, "groups64 `{name}` bit index {bit} exceeds 0..=63")
            }
            Self::UnknownPermFlag(flag) => write!(f, "unknown 16-bit permission flag `{flag}`"),
            Self::UnknownRoleReference { context, role } => {
                write!(f, "unknown role `{role}` referenced in `{context}`")
            }
            Self::UnknownProviderReference(provider) => {
                write!(f, "unknown roads provider `{provider}`")
            }
            Self::InvalidPrincipalSpec(spec) => write!(
                f,
                "invalid principal `{spec}` (expected `local:<uid>` or `<roads_dom>:<uid>`)"
            ),
            Self::InvalidHexValue { field, value } => {
                write!(f, "invalid hex/integer in `{field}`: `{value}`")
            }
            Self::ProviderSlotZeroReserved(provider) => {
                write!(f, "roads provider `{provider}` cannot use slot 0")
            }
            Self::DuplicateProviderSlot(slot) => {
                write!(f, "duplicate roads provider slot {slot}")
            }
            Self::CyclicRoleHierarchy(roles) => {
                write!(f, "cyclic role inheritance detected among: {}", roles.join(", "))
            }
            Self::TooManyRoles(count) => write!(f, "too many roles: {count} exceeds 65535"),
            Self::TooManyScopes(count) => write!(f, "too many scopes: {count} exceeds 65535"),
            Self::InvalidQuotaProfile(message) => write!(f, "invalid quota profile: {message}"),
            Self::UnknownQuotaProfile(name) => write!(f, "unknown quota profile `{name}`"),
        }
    }
}

impl std::error::Error for CompileError {}

#[derive(Clone, Debug, Default)]
pub struct ScopeDeltaSpec {
    pub mode: Option<ScopeMode>,
    pub replace_parent_scope: bool,
    pub grant: PermMask,
    pub narrow: PermMask,
    pub guard_deny: PermMask,
}

#[derive(Clone, Debug, Default)]
pub struct RoleSpec {
    pub includes: Vec<String>,
    pub groups64: Vec<String>,
    pub acls: BTreeMap<String, ScopeDeltaSpec>,
    pub quota: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ScopeQuotaSpec {
    pub guardrail_quota: Option<String>,
    pub default_quota: Option<String>,
    pub role_quotas: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct RoadsProviderSpec {
    pub domain: String,
    pub slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub max_crl_staleness_sec: u32,
    pub allowed_groups64_ceiling: Vec<String>,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<String>,
    pub claim_role_map: BTreeMap<u64, Vec<String>>,
    pub ceiling_quota: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct UserAclOverrideSpec {
    pub allow: PermMask,
    pub deny: PermMask,
}

#[derive(Clone, Debug, Default)]
pub struct PrincipalOverrideSpec {
    pub add_roles: Vec<String>,
    pub drop_roles: Vec<String>,
    pub acls: BTreeMap<String, UserAclOverrideSpec>,
    pub quota: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ParsedRbacConfig {
    pub groups64: BTreeMap<String, u8>,
    pub anonymous_enable: bool,
    pub anon_perm_ceiling: PermMask,
    pub anon_acls: BTreeMap<String, ScopeDeltaSpec>,
    pub roles: BTreeMap<String, RoleSpec>,
    pub providers: BTreeMap<String, RoadsProviderSpec>,
    pub memberships: BTreeMap<String, Vec<String>>,
    pub principal_overrides: BTreeMap<String, PrincipalOverrideSpec>,
    pub quota_profiles: BTreeMap<String, QuotaProfile>,
    pub scope_quotas: BTreeMap<String, ScopeQuotaSpec>,
}

/// The compiler's canonical intermediate representation.
#[derive(Clone, Debug)]
pub struct CompiledPolicyIr {
    pub domain_name: String,
    pub domain_hash: [u8; 16],
    pub anon_perm_ceiling: PermMask,
    pub role_names: Vec<String>,
    pub providers: Vec<CompiledProviderIr>,
    pub claim_maps: Vec<CompiledClaimMapIr>,
    pub scopes: Vec<CompiledScopeIr>,
    pub scope_role_rules: Vec<CompiledScopeRoleRuleIr>,
    pub principals: Vec<CompiledPrincipalIr>,
    pub quota: QuotaPolicy,
    pub quota_profile_names: Vec<String>,
}

pub type CompiledProviderIr = ProviderRecord;
pub type CompiledClaimMapIr = ClaimMapRecord;
pub type CompiledScopeIr = ScopeRecord;
pub type CompiledScopeRoleRuleIr = ScopeRuleEntry;
pub type CompiledUserScopeOverrideIr = UserScopeOverride;
pub type CompiledPrincipalIr = PrincipalRecord;

pub const PRIN_FLAG_HAS_EXPLICIT_ROLES: u16 = 0x0001;
pub const PRIN_FLAG_HAS_DROP_ROLES: u16 = 0x0002;

pub fn parse_perm_name(name: &str) -> Result<PermMask, CompileError> {
    match name {
        "walk" => Ok(PermMask::WALK),
        "read" => Ok(PermMask::READ),
        "write" => Ok(PermMask::WRITE),
        "append" => Ok(PermMask::APPEND),
        "create" => Ok(PermMask::CREATE),
        "remove" => Ok(PermMask::REMOVE),
        "stat" => Ok(PermMask::STAT),
        "wstat" => Ok(PermMask::WSTAT),
        "exec" => Ok(PermMask::EXEC),
        "lease_read" => Ok(PermMask::LEASE_READ),
        "lease_write" => Ok(PermMask::LEASE_WRITE),
        "stream" => Ok(PermMask::STREAM),
        "delegate" => Ok(PermMask::DELEGATE),
        other => Err(CompileError::UnknownPermFlag(other.to_owned())),
    }
}

pub fn normalize_scope_path(raw: &str) -> String {
    r9_rbac::normalize_scope_path(raw)
}

/// `Keyed_BLAKE3(domain_hash || "r9 rbac scope v1", "r9 scope tpht" || path)`.
pub fn compute_scope_path_hash64(domain_hash: &[u8; 16], canon_path: &str) -> u64 {
    let mut key = [0u8; 32];
    key[0..16].copy_from_slice(domain_hash);
    key[16..32].copy_from_slice(b"r9 rbac scope v1");
    let mut hasher = Blake3::new_keyed(&key);
    hasher.update(b"r9 scope tpht");
    hasher.update(canon_path.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

pub use r9_rbac::derive_federated_local_uid;

/// Detached R9US v2 serving-domain `users` input for the offline membership compiler.
pub struct SignedUsers<'a> {
    pub domain: &'a str,
    pub body: &'a [u8],
    pub signature: &'a [u8],
    pub min_sequence: u64,
}

/// Return the verified directory sequence and the R9RBAC02 image bound to that snapshot.
/// The existing Nix IR lacks full-width identities and explicit mappings.
pub fn compile_membership(
    policy: writer::Policy,
    users: SignedUsers<'_>,
    pin: &RootPin,
    seed: &[u8; 32],
    limits: PolicyLimits,
) -> Result<(u64, Vec<u8>), membership::Error> {
    let labels = writer::VerifiedLabels::verify_users(
        pin,
        users.domain,
        users.signature,
        users.body,
        users.min_sequence,
    )?;
    Ok((labels.sequence(), policy.sign(&labels, seed, limits)?))
}

pub fn compile_nix_to_ir(
    domain_name: &str,
    nix_src: &str,
    prev_snapshot: Option<&DecodedPolicySnapshot>,
) -> Result<CompiledPolicyIr, CompileError> {
    let parsed = extract_rbac_config_from_nix(nix_src)?;
    compile_parsed_config(domain_name, &parsed, prev_snapshot)
}

pub fn compile_parsed_config(
    domain_name: &str,
    cfg: &ParsedRbacConfig,
    prev_snapshot: Option<&DecodedPolicySnapshot>,
) -> Result<CompiledPolicyIr, CompileError> {
    let domain_hash = hash_auth_domain(domain_name);

    let resolve_groups64 = |names: &[String]| -> Result<u64, CompileError> {
        let mut mask = 0u64;
        for name in names {
            let &bit =
                cfg.groups64.get(name).ok_or_else(|| CompileError::UnknownGroup64(name.clone()))?;
            if bit >= 64 {
                return Err(CompileError::Group64BitOutOfRange {
                    name: name.clone(),
                    bit: bit as u64,
                });
            }
            mask |= 1u64 << bit;
        }
        Ok(mask)
    };

    let role_names: Vec<String> = cfg.roles.keys().cloned().collect();
    if role_names.len() > u16::MAX as usize {
        return Err(CompileError::TooManyRoles(role_names.len()));
    }
    let role_id_by_name: BTreeMap<&str, u16> =
        role_names.iter().enumerate().map(|(index, name)| (name.as_str(), index as u16)).collect();

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.insert("/".to_owned());
    for path in cfg.anon_acls.keys() {
        all_paths.insert(normalize_scope_path(path));
    }
    for role in cfg.roles.values() {
        for path in role.acls.keys() {
            all_paths.insert(normalize_scope_path(path));
        }
    }
    for overrides in cfg.principal_overrides.values() {
        for path in overrides.acls.keys() {
            all_paths.insert(normalize_scope_path(path));
        }
    }
    for path in cfg.scope_quotas.keys() {
        all_paths.insert(normalize_scope_path(path));
    }
    if all_paths.len() > u16::MAX as usize {
        return Err(CompileError::TooManyScopes(all_paths.len()));
    }

    let mut ordered_paths: Vec<String> = all_paths.into_iter().collect();
    ordered_paths.sort_by(|a, b| {
        let a_root = a == "/";
        let b_root = b == "/";
        b_root.cmp(&a_root).then_with(|| a.len().cmp(&b.len())).then_with(|| a.cmp(b))
    });
    let scope_id_by_path: BTreeMap<&str, u16> = ordered_paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index as u16))
        .collect();

    let find_parent_scope = |path: &str| -> Option<u16> {
        if path == "/" {
            return None;
        }
        if path.starts_with("svc://") {
            return Some(0);
        }
        let mut cursor = path;
        while let Some(slash) = cursor.rfind('/') {
            let candidate = if slash == 0 { "/" } else { &cursor[..slash] };
            if let Some(&parent) = scope_id_by_path.get(candidate) {
                return Some(parent);
            }
            if slash == 0 {
                break;
            }
            cursor = &cursor[..slash];
        }
        Some(0)
    };
    let scope_topo: Vec<(u16, Option<u16>)> = ordered_paths
        .iter()
        .enumerate()
        .map(|(index, path)| (index as u16, find_parent_scope(path)))
        .collect();

    let num_roles = role_names.len();
    let mut in_degree = vec![0usize; num_roles];
    let mut children: Vec<Vec<u16>> = vec![Vec::new(); num_roles];
    let mut parents_of: Vec<Vec<u16>> = vec![Vec::new(); num_roles];

    for (role_index, role_name) in role_names.iter().enumerate() {
        let role = &cfg.roles[role_name];
        for parent_name in &role.includes {
            let &parent_id = role_id_by_name.get(parent_name.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("roles.{role_name}.includes"),
                    role: parent_name.clone(),
                }
            })?;
            parents_of[role_index].push(parent_id);
            children[parent_id as usize].push(role_index as u16);
            in_degree[role_index] += 1;
        }
    }

    let mut queue: VecDeque<u16> = in_degree
        .iter()
        .enumerate()
        .filter_map(|(index, &degree)| (degree == 0).then_some(index as u16))
        .collect();
    let mut topo_roles = Vec::with_capacity(num_roles);
    while let Some(role_id) = queue.pop_front() {
        topo_roles.push(role_id);
        for &child in &children[role_id as usize] {
            in_degree[child as usize] -= 1;
            if in_degree[child as usize] == 0 {
                queue.push_back(child);
            }
        }
    }
    if topo_roles.len() != num_roles {
        let stuck: Vec<String> = in_degree
            .iter()
            .enumerate()
            .filter(|&(_, &degree)| degree > 0)
            .map(|(index, _)| role_names[index].clone())
            .collect();
        return Err(CompileError::CyclicRoleHierarchy(stuck));
    }

    let mut ancestor_closure: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); num_roles];
    let mut role_groups64 = vec![0u64; num_roles];
    let mut matrix: BTreeMap<(u16, u16), (PermMask, PermMask)> = BTreeMap::new();
    let mut scope_modes = vec![ScopeMode::LegacyGroups64; ordered_paths.len()];

    for (path, delta) in &cfg.anon_acls {
        let scope_id = scope_id_by_path[normalize_scope_path(path).as_str()];
        if let Some(mode) = delta.mode {
            scope_modes[scope_id as usize] = mode;
        } else if !delta.grant.is_empty()
            || !delta.narrow.is_empty()
            || !delta.guard_deny.is_empty()
        {
            scope_modes[scope_id as usize] = ScopeMode::ExplicitAcl;
        }
    }

    for &role_id in &topo_roles {
        let role_name = &role_names[role_id as usize];
        let role = &cfg.roles[role_name];

        let mut ancestors = BTreeSet::new();
        ancestors.insert(role_id);
        let mut groups64 = resolve_groups64(&role.groups64)?;
        for &parent in &parents_of[role_id as usize] {
            ancestors.extend(ancestor_closure[parent as usize].iter().copied());
            groups64 |= role_groups64[parent as usize];
        }
        ancestor_closure[role_id as usize] = ancestors;
        role_groups64[role_id as usize] = groups64;

        let mut role_deltas: BTreeMap<u16, &ScopeDeltaSpec> = BTreeMap::new();
        for (raw_path, delta) in &role.acls {
            let normalized = normalize_scope_path(raw_path);
            let scope_id = scope_id_by_path[normalized.as_str()];
            if let Some(mode) = delta.mode {
                scope_modes[scope_id as usize] = mode;
            } else if !delta.grant.is_empty()
                || !delta.narrow.is_empty()
                || !delta.guard_deny.is_empty()
            {
                scope_modes[scope_id as usize] = ScopeMode::ExplicitAcl;
            }
            role_deltas.insert(scope_id, delta);
        }

        for &(scope_id, parent_scope) in &scope_topo {
            let mut parent_role_allow = PermMask::EMPTY;
            let mut parent_role_guard = PermMask::EMPTY;
            for &parent in &parents_of[role_id as usize] {
                if let Some(&(allow, guard)) = matrix.get(&(scope_id, parent)) {
                    parent_role_allow = parent_role_allow.union(allow);
                    parent_role_guard = parent_role_guard.union(guard);
                }
            }

            let delta = role_deltas.get(&scope_id).copied();
            let replace_parent = delta.is_some_and(|d| d.replace_parent_scope);
            let (ancestor_scope_allow, ancestor_scope_guard) = match parent_scope {
                Some(parent) if !replace_parent => matrix
                    .get(&(parent, role_id))
                    .copied()
                    .unwrap_or((PermMask::EMPTY, PermMask::EMPTY)),
                Some(parent) => {
                    let (_, guard) = matrix
                        .get(&(parent, role_id))
                        .copied()
                        .unwrap_or((PermMask::EMPTY, PermMask::EMPTY));
                    (PermMask::EMPTY, guard)
                }
                None => (PermMask::EMPTY, PermMask::EMPTY),
            };

            let grant = delta.map_or(PermMask::EMPTY, |d| d.grant);
            let narrow = delta.map_or(PermMask::EMPTY, |d| d.narrow);
            let guard = delta.map_or(PermMask::EMPTY, |d| d.guard_deny);
            if (grant.0 | narrow.0 | guard.0) & !PermMask::ALL_V1.0 != 0 {
                return Err(CompileError::InvalidHexValue {
                    field: format!("roles.{role_name}.acls"),
                    value: format!("0x{:04x}", grant.0 | narrow.0 | guard.0),
                });
            }

            let effective_allow =
                parent_role_allow.union(ancestor_scope_allow).difference(narrow).union(grant);
            let effective_guard = parent_role_guard.union(ancestor_scope_guard).union(guard);
            if !effective_allow.is_empty() || !effective_guard.is_empty() {
                matrix.insert((scope_id, role_id), (effective_allow, effective_guard));
            }
        }
    }

    let mut anon_deltas: BTreeMap<u16, &ScopeDeltaSpec> = BTreeMap::new();
    for (path, delta) in &cfg.anon_acls {
        anon_deltas.insert(scope_id_by_path[normalize_scope_path(path).as_str()], delta);
    }
    if cfg.anonymous_enable {
        for &(scope_id, parent_scope) in &scope_topo {
            let delta = anon_deltas.get(&scope_id).copied();
            let replace_parent = delta.is_some_and(|d| d.replace_parent_scope);
            let (ancestor_scope_allow, ancestor_scope_guard) = match parent_scope {
                Some(parent) if !replace_parent => matrix
                    .get(&(parent, ANON_ROLE_ID))
                    .copied()
                    .unwrap_or((PermMask::EMPTY, PermMask::EMPTY)),
                Some(parent) => {
                    let (_, guard) = matrix
                        .get(&(parent, ANON_ROLE_ID))
                        .copied()
                        .unwrap_or((PermMask::EMPTY, PermMask::EMPTY));
                    (PermMask::EMPTY, guard)
                }
                None => (PermMask::EMPTY, PermMask::EMPTY),
            };
            let grant = delta.map_or(PermMask::EMPTY, |d| d.grant);
            let narrow = delta.map_or(PermMask::EMPTY, |d| d.narrow);
            let guard = delta.map_or(PermMask::EMPTY, |d| d.guard_deny);
            let effective_allow = ancestor_scope_allow.difference(narrow).union(grant);
            let effective_guard = ancestor_scope_guard.union(guard);
            if !effective_allow.is_empty() || !effective_guard.is_empty() {
                matrix.insert((scope_id, ANON_ROLE_ID), (effective_allow, effective_guard));
            }
        }
    }

    for overrides in cfg.principal_overrides.values() {
        for raw_path in overrides.acls.keys() {
            let scope_id = scope_id_by_path[normalize_scope_path(raw_path).as_str()];
            if scope_modes[scope_id as usize] == ScopeMode::LegacyGroups64 {
                scope_modes[scope_id as usize] = ScopeMode::ExplicitAcl;
            }
        }
    }

    let mut seen_slots = BTreeSet::new();
    let mut provider_slot_by_name: BTreeMap<String, u16> = BTreeMap::new();
    provider_slot_by_name.insert("local".to_owned(), 0);
    provider_slot_by_name.insert(domain_name.to_owned(), 0);

    let mut providers = Vec::with_capacity(1 + cfg.providers.len());
    providers.push(ProviderRecord {
        provider_slot: 0,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: domain_hash,
        allowed_groups64_ceiling: u64::MAX,
        allowed_perm_ceiling: PermMask::ALL_V1,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    });

    let mut claim_maps = Vec::new();
    for provider in cfg.providers.values() {
        if provider.slot == 0 {
            return Err(CompileError::ProviderSlotZeroReserved(provider.domain.clone()));
        }
        if !seen_slots.insert(provider.slot) {
            return Err(CompileError::DuplicateProviderSlot(provider.slot));
        }
        provider_slot_by_name.insert(provider.domain.clone(), provider.slot);

        let mut default_closed = BTreeSet::new();
        for role_name in &provider.default_roles {
            let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("roadsProviders.{}.defaultRoles", provider.domain),
                    role: role_name.clone(),
                }
            })?;
            default_closed.extend(ancestor_closure[role_id as usize].iter().copied());
        }

        for (&required_mask, mapped_roles) in &provider.claim_role_map {
            let claim_bit_index = required_mask.trailing_zeros().min(63) as u8;
            for role_name in mapped_roles {
                let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                    CompileError::UnknownRoleReference {
                        context: format!("roadsProviders.{}.claimRoleMap", provider.domain),
                        role: role_name.clone(),
                    }
                })?;
                for &closed in &ancestor_closure[role_id as usize] {
                    claim_maps.push(ClaimMapRecord {
                        provider_slot: provider.slot,
                        claim_bit_index,
                        required_mask,
                        role_id: closed,
                    });
                }
            }
        }

        providers.push(ProviderRecord {
            provider_slot: provider.slot,
            enabled: provider.enabled,
            crl_fail_closed: provider.crl_fail_closed,
            provider_domain_hash: hash_auth_domain(&provider.domain),
            allowed_groups64_ceiling: resolve_groups64(&provider.allowed_groups64_ceiling)?,
            allowed_perm_ceiling: provider.allowed_perm_ceiling,
            default_roles: default_closed.into_iter().collect(),
            max_crl_staleness_sec: provider.max_crl_staleness_sec,
        });
    }
    providers.sort_by_key(|provider| provider.provider_slot);
    claim_maps.sort_by_key(|claim| (claim.provider_slot, claim.claim_bit_index, claim.role_id));
    claim_maps.dedup_by_key(|claim| (claim.provider_slot, claim.claim_bit_index, claim.role_id));

    let parse_principal_key = |spec: &str| -> Result<(u16, u32), CompileError> {
        let (domain_part, uid_part) = spec
            .split_once(':')
            .ok_or_else(|| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        let &slot = provider_slot_by_name
            .get(domain_part)
            .ok_or_else(|| CompileError::UnknownProviderReference(domain_part.to_owned()))?;
        let uid = uid_part
            .parse::<u32>()
            .map_err(|_| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        if uid == 0 || uid == ANON_UID {
            return Err(CompileError::InvalidPrincipalSpec(spec.to_owned()));
        }
        Ok((slot, uid))
    };

    let mut profiles = vec![QuotaProfile::unlimited(), QuotaProfile::default_anon()];
    let mut quota_profile_names = vec!["unlimited".to_owned(), "defaultAnon".to_owned()];
    let mut profile_ids: BTreeMap<String, QuotaProfileId> = BTreeMap::new();
    profile_ids.insert("unlimited".to_owned(), QuotaProfileId::UNLIMITED);
    profile_ids.insert("defaultAnon".to_owned(), QuotaProfileId::DEFAULT_ANON);
    for (name, profile) in &cfg.quota_profiles {
        if profiles.len() >= u16::MAX as usize {
            return Err(CompileError::TooManyScopes(profiles.len()));
        }
        profile.validate().map_err(|_| {
            CompileError::InvalidQuotaProfile(format!("profile `{name}` failed validation"))
        })?;
        let id = QuotaProfileId(profiles.len() as u16);
        profile_ids.insert(name.clone(), id);
        quota_profile_names.push(name.clone());
        profiles.push(*profile);
    }
    let resolve_quota_id = |name: &str| -> Result<QuotaProfileId, CompileError> {
        profile_ids
            .get(name)
            .copied()
            .ok_or_else(|| CompileError::UnknownQuotaProfile(name.to_owned()))
    };
    let mut quota_bindings: Vec<QuotaBinding> = Vec::new();
    for (role_name, role) in &cfg.roles {
        if let Some(quota_name) = &role.quota {
            let role_id = role_id_by_name[role_name.as_str()];
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::RoleDefault,
                scope_id: 0xFFFF,
                provider_slot: 0,
                subject_id: role_id,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    for (scope_path, spec) in &cfg.scope_quotas {
        let normalized = normalize_scope_path(scope_path);
        let scope_id = scope_id_by_path[normalized.as_str()];
        if let Some(quota_name) = &spec.guardrail_quota {
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::ScopeGuardrail,
                scope_id,
                provider_slot: 0,
                subject_id: 0,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
        if let Some(quota_name) = &spec.default_quota {
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::ScopeDefault,
                scope_id,
                provider_slot: 0,
                subject_id: 0,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
        for (role_name, quota_name) in &spec.role_quotas {
            let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("scopes.{scope_path}.roleQuotas"),
                    role: role_name.clone(),
                }
            })?;
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::RoleScopeQuota,
                scope_id,
                provider_slot: 0,
                subject_id: role_id,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    for provider in cfg.providers.values() {
        if let Some(quota_name) = &provider.ceiling_quota {
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::ProviderCeiling,
                scope_id: 0xFFFF,
                provider_slot: provider.slot,
                subject_id: 0,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    for (principal_spec, overrides) in &cfg.principal_overrides {
        if let Some(quota_name) = &overrides.quota {
            let (slot, uid) = parse_principal_key(principal_spec)?;
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::PrincipalOverride,
                scope_id: 0xFFFF,
                provider_slot: slot,
                subject_id: 0,
                principal_uid: uid,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    quota_bindings.sort_by_key(|binding| {
        (
            binding.kind as u8,
            binding.scope_id,
            binding.provider_slot,
            binding.subject_id,
            binding.principal_uid,
            binding.quota_id.0,
        )
    });
    let quota = QuotaPolicy { profiles, bindings: quota_bindings };
    quota
        .validate()
        .map_err(|error| CompileError::InvalidQuotaProfile(format!("{error:?}")))?;

    let mut raw_principal_roles: BTreeMap<(u16, u32), BTreeSet<u16>> = BTreeMap::new();
    for (role_name, members) in &cfg.memberships {
        let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
            CompileError::UnknownRoleReference {
                context: format!("memberships.{role_name}"),
                role: role_name.clone(),
            }
        })?;
        for member in members {
            let key = parse_principal_key(member)?;
            raw_principal_roles.entry(key).or_default().insert(role_id);
        }
    }

    let mut all_principals: BTreeSet<(u16, u32)> = raw_principal_roles.keys().copied().collect();
    let mut parsed_overrides: BTreeMap<(u16, u32), &PrincipalOverrideSpec> = BTreeMap::new();
    for (spec, overrides) in &cfg.principal_overrides {
        let key = parse_principal_key(spec)?;
        all_principals.insert(key);
        parsed_overrides.insert(key, overrides);
    }

    let provider_by_slot: BTreeMap<u16, &ProviderRecord> =
        providers.iter().map(|p| (p.provider_slot, p)).collect();

    let mut principals = Vec::with_capacity(all_principals.len());
    for (slot, uid) in all_principals {
        let provider = provider_by_slot[&slot];
        let mut seed_roles: BTreeSet<u16> = provider.default_roles.iter().copied().collect();
        if let Some(explicit) = raw_principal_roles.get(&(slot, uid)) {
            seed_roles.extend(explicit.iter().copied());
        }

        let mut flags = 0u16;
        let mut overrides_ir = Vec::new();
        if let Some(overrides) = parsed_overrides.get(&(slot, uid)) {
            for role_name in &overrides.add_roles {
                let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                    CompileError::UnknownRoleReference {
                        context: format!("principalOverrides.{slot}:{uid}.addRoles"),
                        role: role_name.clone(),
                    }
                })?;
                seed_roles.insert(role_id);
            }
            if !overrides.drop_roles.is_empty() {
                flags |= PRIN_FLAG_HAS_DROP_ROLES;
                for role_name in &overrides.drop_roles {
                    let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                        CompileError::UnknownRoleReference {
                            context: format!("principalOverrides.{slot}:{uid}.dropRoles"),
                            role: role_name.clone(),
                        }
                    })?;
                    seed_roles.remove(&role_id);
                }
            }
            for (raw_path, override_spec) in &overrides.acls {
                let scope_id = scope_id_by_path[normalize_scope_path(raw_path).as_str()];
                if !override_spec.allow.is_empty() || !override_spec.deny.is_empty() {
                    overrides_ir.push(UserScopeOverride {
                        scope_id,
                        allow: override_spec.allow,
                        deny: override_spec.deny,
                    });
                }
            }
        }
        overrides_ir.sort_by_key(|override_spec| override_spec.scope_id);

        let mut closed_roles = BTreeSet::new();
        for &role in &seed_roles {
            closed_roles.extend(ancestor_closure[role as usize].iter().copied());
        }
        if let Some(overrides) = parsed_overrides.get(&(slot, uid)) {
            for role_name in &overrides.drop_roles {
                if let Some(&role_id) = role_id_by_name.get(role_name.as_str()) {
                    closed_roles.remove(&role_id);
                }
            }
        }
        if !closed_roles.is_empty() {
            flags |= PRIN_FLAG_HAS_EXPLICIT_ROLES;
        }

        let mut projected_groups64 = 0u64;
        for &role in &closed_roles {
            projected_groups64 |= role_groups64[role as usize];
        }
        projected_groups64 &= provider.allowed_groups64_ceiling;

        let mapped_local_uid = derive_federated_local_uid(&domain_hash, slot, uid);
        principals.push(PrincipalRecord {
            provider_slot: slot,
            flags,
            principal_uid: uid,
            mapped_local_uid,
            projected_groups64,
            active_roles: closed_roles.into_iter().collect(),
            overrides: overrides_ir,
        });
    }
    principals.sort_by_key(|principal| {
        ((principal.provider_slot as u64) << 32) | principal.principal_uid as u64
    });

    let scope_role_rules: Vec<ScopeRuleEntry> = matrix
        .into_iter()
        .map(|((scope_id, role_id), (allow, guard_deny))| ScopeRuleEntry {
            scope_id,
            role_id,
            allow,
            guard_deny,
        })
        .collect();

    let new_anon_ceiling =
        if cfg.anonymous_enable { cfg.anon_perm_ceiling } else { PermMask::EMPTY };
    let provisional_scopes: Vec<ScopeRecord> = ordered_paths
        .iter()
        .enumerate()
        .map(|(index, canon_path)| ScopeRecord {
            scope_id: index as u16,
            parent_scope_id: scope_topo[index].1.unwrap_or(0),
            canon_path: canon_path.clone(),
            path_hash64: compute_scope_path_hash64(&domain_hash, canon_path),
            scope_mode: scope_modes[index],
            stateless_epoch: 1,
            flags: 0,
        })
        .collect();
    let candidate_ir = CompiledPolicyIr {
        domain_name: domain_name.to_owned(),
        domain_hash,
        anon_perm_ceiling: new_anon_ceiling,
        role_names: role_names.clone(),
        providers: providers.clone(),
        claim_maps: claim_maps.clone(),
        scopes: provisional_scopes,
        scope_role_rules: scope_role_rules.clone(),
        principals: principals.clone(),
        quota,
        quota_profile_names,
    };
    let stateless_epochs =
        compute_next_stateless_epochs(&ordered_paths, &scope_topo, &candidate_ir, prev_snapshot);

    let mut ir = candidate_ir;
    for (index, scope) in ir.scopes.iter_mut().enumerate() {
        scope.stateless_epoch = stateless_epochs[index];
    }
    Ok(ir)
}

fn compute_next_stateless_epochs(
    ordered_paths: &[String],
    scope_topo: &[(u16, Option<u16>)],
    candidate_ir: &CompiledPolicyIr,
    previous: Option<&DecodedPolicySnapshot>,
) -> Vec<u16> {
    let count = ordered_paths.len();
    let Some(previous) = previous else {
        return vec![1u16; count];
    };

    let old_policy = previous.to_decoded_policy();
    let new_policy = crate::rbac_wire::DecodedPolicySnapshot::from_ir(candidate_ir).to_decoded_policy();
    let old_idx = r9_rbac::PolicyScopeIndex::new(&old_policy);
    let new_idx = r9_rbac::PolicyScopeIndex::new(&new_policy);

    let previous_scope_by_path: BTreeMap<&str, (u16, u16)> = previous
        .scopes
        .iter()
        .map(|scope| (scope.canon_path.as_str(), (scope.scope_id, scope.stateless_epoch)))
        .collect();

    let mut epochs = vec![1u16; count];
    let mut read_narrowed = vec![false; count];

    let new_rule_map: BTreeMap<(u16, u16), PermMask> = candidate_ir
        .scope_role_rules
        .iter()
        .map(|rule| ((rule.scope_id, rule.role_id), rule.allow.difference(rule.guard_deny)))
        .collect();
    let previous_rule_map: BTreeMap<(u16, u16), PermMask> = previous
        .scope_role_rules
        .iter()
        .map(|rule| ((rule.scope_id, rule.role_id), rule.allow.difference(rule.guard_deny)))
        .collect();

    for (index, path) in ordered_paths.iter().enumerate() {
        let new_scope_id = index as u16;
        let Some(&(old_scope_id, old_epoch)) = previous_scope_by_path.get(path.as_str()) else {
            epochs[index] = 1;
            continue;
        };
        epochs[index] = old_epoch.max(1);

        // 1. Check recorded principals (including cross-role guardrailDeny, ceiling, provider.enabled).
        for old_principal in &previous.principals {
            let old_had_read =
                previous.eval_principal_perm(old_principal, old_scope_id).contains(PermMask::READ);
            if !old_had_read {
                continue;
            }
            let still_has_read = new_policy
                .resolve_principal(old_principal.provider_slot, old_principal.principal_uid, 0)
                .is_some_and(|ctx| ctx.evaluate_scope(&new_idx, new_scope_id).contains(PermMask::READ));
            if !still_has_read {
                read_narrowed[index] = true;
                break;
            }
        }

        // 2. Check anonymous Tier-0 READ narrowing (disable or permCeiling/ACL change).
        if !read_narrowed[index]
            && old_policy.resolve_anonymous().evaluate_scope(&old_idx, old_scope_id).contains(PermMask::READ)
            && !new_policy.resolve_anonymous().evaluate_scope(&new_idx, new_scope_id).contains(PermMask::READ)
        {
            read_narrowed[index] = true;
        }

        // 3. Check transient provider default/claim READ narrowing (e.g. provider-disable or ceiling drop).
        if !read_narrowed[index] {
            'prov: for old_prov in &previous.providers {
                for claims in [0u64, u64::MAX] {
                    let probe_uid = u32::MAX - 1;
                    let old_had = old_policy
                        .resolve_principal(old_prov.provider_slot, probe_uid, claims)
                        .is_some_and(|c| c.evaluate_scope(&old_idx, old_scope_id).contains(PermMask::READ));
                    if old_had {
                        let new_has = new_policy
                            .resolve_principal(old_prov.provider_slot, probe_uid, claims)
                            .is_some_and(|c| c.evaluate_scope(&new_idx, new_scope_id).contains(PermMask::READ));
                        if !new_has {
                            read_narrowed[index] = true;
                            break 'prov;
                        }
                    }
                }
            }
        }

        // 4. Check raw per-role rule READ narrowing even when no principal currently holds the role.
        if !read_narrowed[index] {
            for (&(old_scope, role_id), &old_net) in &previous_rule_map {
                if old_scope == old_scope_id && old_net.contains(PermMask::READ) {
                    let new_net = new_rule_map
                        .get(&(new_scope_id, role_id))
                        .copied()
                        .unwrap_or(PermMask::EMPTY);
                    if !new_net.contains(PermMask::READ) {
                        read_narrowed[index] = true;
                        break;
                    }
                }
            }
        }
    }

    for index in 0..count {
        if let Some(parent) = scope_topo[index].1
            && read_narrowed[parent as usize]
        {
            read_narrowed[index] = true;
        }
        if read_narrowed[index] {
            epochs[index] = epochs[index].wrapping_add(1).max(1);
        }
    }
    epochs
}

// --- Nix AST extraction (`mesh.rbac.*`) ---

pub fn extract_rbac_config_from_nix(nix_src: &str) -> Result<ParsedRbacConfig, CompileError> {
    let root = parse_checked(nix_src).map_err(|e| CompileError::Cst(e.to_string()))?;
    let top = root_attrset(&root).map_err(|e| CompileError::Cst(e.to_string()))?;

    let mut cfg = ParsedRbacConfig {
        groups64: BTreeMap::new(),
        anonymous_enable: true,
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        anon_acls: BTreeMap::new(),
        roles: BTreeMap::new(),
        providers: BTreeMap::new(),
        memberships: BTreeMap::new(),
        principal_overrides: BTreeMap::new(),
        quota_profiles: BTreeMap::new(),
        scope_quotas: BTreeMap::new(),
    };
    visit_attrset_prefix(&top, &[], &mut cfg)?;
    Ok(cfg)
}

/// Reads `networking.domain` from the same source when `--dom` is omitted.
pub fn extract_domain_name(nix_src: &str) -> Option<String> {
    let root = parse_checked(nix_src).ok()?;
    let top = root_attrset(&root).ok()?;
    find_domain_in_attrset(&top)
}

fn find_domain_in_attrset(set: &ast::AttrSet) -> Option<String> {
    for entry in set.attrpath_values() {
        let Some(attrpath) = entry.attrpath() else {
            continue;
        };
        let Some(segments) =
            attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        if segments.len() == 2
            && segments[0] == "networking"
            && segments[1] == "domain"
            && let ast::Expr::Str(string) = &value
            && let Some(domain) = decode_simple_nix_str(string)
        {
            return Some(domain);
        }
        if let ast::Expr::AttrSet(child) = &value
            && let Some(domain) = find_domain_in_attrset(child)
        {
            return Some(domain);
        }
    }
    None
}

fn visit_attrset_prefix(
    set: &ast::AttrSet,
    prefix: &[String],
    cfg: &mut ParsedRbacConfig,
) -> Result<(), CompileError> {
    for entry in set.attrpath_values() {
        let Some(attrpath) = entry.attrpath() else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        let segments: Option<Vec<String>> =
            attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect();
        let Some(segments) = segments else {
            continue;
        };

        let mut full = Vec::with_capacity(prefix.len() + segments.len());
        full.extend_from_slice(prefix);
        full.extend(segments);
        let refs: Vec<&str> = full.iter().map(String::as_str).collect();

        match refs.as_slice() {
            ["mesh"] | ["mesh", "rbac"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    visit_attrset_prefix(&subset, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "groups64"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    for item in subset.attrpath_values() {
                        if let (Some(name), Some(v)) = (single_key(&item), item.value()) {
                            let bit = extract_u64(&v, &format!("groups64.{name}"))?;
                            if bit >= 64 {
                                return Err(CompileError::Group64BitOutOfRange { name, bit });
                            }
                            cfg.groups64.insert(name, bit as u8);
                        }
                    }
                }
            }
            ["mesh", "rbac", "groups64", name] => {
                let bit = extract_u64(&value, &format!("groups64.{name}"))?;
                if bit >= 64 {
                    return Err(CompileError::Group64BitOutOfRange {
                        name: (*name).to_owned(),
                        bit,
                    });
                }
                cfg.groups64.insert((*name).to_owned(), bit as u8);
            }
            ["mesh", "rbac", "anonymous"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    visit_attrset_prefix(&subset, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "anonymous", "enable"] => {
                cfg.anonymous_enable = extract_bool(&value).unwrap_or(true);
            }
            ["mesh", "rbac", "anonymous", "permCeiling"] => {
                cfg.anon_perm_ceiling = extract_perm_list(&value)?;
            }
            ["mesh", "rbac", "anonymous", "acls"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    for item in subset.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(scope_set))) =
                            (single_key(&item), item.value())
                        {
                            cfg.anon_acls.insert(scope, extract_scope_delta(&scope_set)?);
                        }
                    }
                }
            }
            ["mesh", "rbac", "anonymous", "acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    cfg.anon_acls.insert((*scope).to_owned(), extract_scope_delta(&scope_set)?);
                }
            }
            ["mesh", "rbac", "roles"]
            | ["mesh", "rbac", "roadsProviders"]
            | ["mesh", "rbac", "memberships"]
            | ["mesh", "rbac", "principalOverrides"]
            | ["mesh", "rbac", "quotaProfiles"]
            | ["mesh", "rbac", "scopes"]
            | ["mesh", "rbac", "federation"]
            | ["mesh", "rbac", "federation", "providers"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    visit_attrset_prefix(&subset, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "quotaProfiles", profile_name] => {
                if let ast::Expr::AttrSet(profile_set) = value {
                    cfg.quota_profiles.insert(
                        (*profile_name).to_owned(),
                        extract_quota_profile(profile_name, &profile_set)?,
                    );
                }
            }
            ["mesh", "rbac", "roles", role_name, "quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.roles.entry((*role_name).to_owned()).or_default().quota = Some(quota);
                }
            }
            ["mesh", "rbac", "scopes", scope_name] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    let spec = cfg.scope_quotas.entry((*scope_name).to_owned()).or_default();
                    populate_scope_quota(&scope_set, spec)?;
                }
            }
            ["mesh", "rbac", "scopes", scope_name, "guardrailQuota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.scope_quotas
                        .entry((*scope_name).to_owned())
                        .or_default()
                        .guardrail_quota = Some(quota);
                }
            }
            ["mesh", "rbac", "scopes", scope_name, "quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.scope_quotas
                        .entry((*scope_name).to_owned())
                        .or_default()
                        .default_quota = Some(quota);
                }
            }
            ["mesh", "rbac", "scopes", scope_name, "roleQuotas"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    let spec = cfg.scope_quotas.entry((*scope_name).to_owned()).or_default();
                    for item in subset.attrpath_values() {
                        if let (Some(role), Some(ast::Expr::Str(string))) =
                            (single_key(&item), item.value())
                            && let Some(quota) = decode_simple_nix_str(&string)
                        {
                            spec.role_quotas.insert(role, quota);
                        }
                    }
                }
            }
            ["mesh", "rbac", "scopes", scope_name, "roleQuotas", role] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.scope_quotas
                        .entry((*scope_name).to_owned())
                        .or_default()
                        .role_quotas
                        .insert((*role).to_owned(), quota);
                }
            }
            ["mesh", "rbac", "federation", "providers", provider_domain] => {
                if let ast::Expr::AttrSet(provider_set) = value {
                    let parsed = extract_provider_spec(provider_domain, &provider_set)?;
                    match cfg.providers.get_mut(*provider_domain) {
                        Some(existing) => {
                            if parsed.slot != 0 {
                                existing.slot = parsed.slot;
                            }
                            if parsed.ceiling_quota.is_some() {
                                existing.ceiling_quota = parsed.ceiling_quota;
                            }
                            if !parsed.allowed_groups64_ceiling.is_empty() {
                                existing.allowed_groups64_ceiling =
                                    parsed.allowed_groups64_ceiling;
                            }
                            if !parsed.default_roles.is_empty() {
                                existing.default_roles = parsed.default_roles;
                            }
                        }
                        None => {
                            cfg.providers.insert((*provider_domain).to_owned(), parsed);
                        }
                    }
                }
            }
            ["mesh", "rbac", "federation", "providers", provider_domain, "ceilingQuota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.providers
                        .entry((*provider_domain).to_owned())
                        .or_insert_with(|| RoadsProviderSpec {
                            domain: (*provider_domain).to_owned(),
                            slot: 0,
                            enabled: true,
                            crl_fail_closed: true,
                            max_crl_staleness_sec: 300,
                            allowed_groups64_ceiling: Vec::new(),
                            allowed_perm_ceiling: PermMask::WALK
                                .union(PermMask::READ)
                                .union(PermMask::STAT),
                            default_roles: Vec::new(),
                            claim_role_map: BTreeMap::new(),
                            ceiling_quota: None,
                        })
                        .ceiling_quota = Some(quota);
                }
            }
            ["mesh", "rbac", "roles", role_name] => {
                if let ast::Expr::AttrSet(role_set) = value {
                    let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                    populate_role_spec(&role_set, role)?;
                }
            }
            ["mesh", "rbac", "roles", role_name, "includes"] => {
                let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                role.includes = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "roles", role_name, "groups64"] => {
                let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                role.groups64 = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "roles", role_name, "acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                    role.acls.insert((*scope).to_owned(), extract_scope_delta(&scope_set)?);
                }
            }
            ["mesh", "rbac", "roadsProviders", provider_domain] => {
                if let ast::Expr::AttrSet(provider_set) = value {
                    cfg.providers.insert(
                        (*provider_domain).to_owned(),
                        extract_provider_spec(provider_domain, &provider_set)?,
                    );
                }
            }
            ["mesh", "rbac", "memberships", role_name] => {
                cfg.memberships.insert((*role_name).to_owned(), extract_string_list(&value)?);
            }
            ["mesh", "rbac", "principalOverrides", principal] => {
                if let ast::Expr::AttrSet(override_set) = value {
                    let overrides =
                        cfg.principal_overrides.entry((*principal).to_owned()).or_default();
                    populate_principal_override(&override_set, overrides)?;
                } else if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.principal_overrides.entry((*principal).to_owned()).or_default().quota =
                        Some(quota);
                }
            }
            ["mesh", "rbac", "principalOverrides", principal, "quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    cfg.principal_overrides.entry((*principal).to_owned()).or_default().quota =
                        Some(quota);
                }
            }
            ["mesh", "rbac", "principalOverrides", principal, "addRoles"] => {
                let overrides = cfg.principal_overrides.entry((*principal).to_owned()).or_default();
                overrides.add_roles = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "principalOverrides", principal, "dropRoles"] => {
                let overrides = cfg.principal_overrides.entry((*principal).to_owned()).or_default();
                overrides.drop_roles = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "principalOverrides", principal, "acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    let overrides =
                        cfg.principal_overrides.entry((*principal).to_owned()).or_default();
                    overrides
                        .acls
                        .insert((*scope).to_owned(), extract_user_acl_override(&scope_set)?);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn populate_role_spec(role_set: &ast::AttrSet, role: &mut RoleSpec) -> Result<(), CompileError> {
    for entry in role_set.attrpath_values() {
        let Some(attrpath) = entry.attrpath() else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        let segments: Option<Vec<String>> =
            attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect();
        let Some(segments) = segments else {
            continue;
        };
        let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["includes"] => role.includes = extract_string_list(&value)?,
            ["groups64"] => role.groups64 = extract_string_list(&value)?,
            ["acls"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    for item in subset.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(scope_set))) =
                            (single_key(&item), item.value())
                        {
                            role.acls.insert(scope, extract_scope_delta(&scope_set)?);
                        }
                    }
                }
            }
            ["acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    role.acls.insert((*scope).to_owned(), extract_scope_delta(&scope_set)?);
                }
            }
            ["quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    role.quota = Some(quota);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_scope_delta(scope_set: &ast::AttrSet) -> Result<ScopeDeltaSpec, CompileError> {
    let mut delta = ScopeDeltaSpec::default();
    for entry in scope_set.attrpath_values() {
        let Some(key) = single_key(&entry) else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        match key.as_str() {
            "mode" => {
                if let ast::Expr::Str(string) = value
                    && let Some(mode) = decode_simple_nix_str(&string)
                {
                    delta.mode = Some(match mode.as_str() {
                        "legacy" => ScopeMode::LegacyGroups64,
                        "intersect" => ScopeMode::IntersectPosix9P,
                        _ => ScopeMode::ExplicitAcl,
                    });
                }
            }
            "replaceParentScope" => {
                delta.replace_parent_scope = extract_bool(&value).unwrap_or(false)
            }
            "grant" => delta.grant = extract_perm_list(&value)?,
            "narrow" => delta.narrow = extract_perm_list(&value)?,
            "guardrailDeny" => delta.guard_deny = extract_perm_list(&value)?,
            _ => {}
        }
    }
    Ok(delta)
}

fn populate_principal_override(
    override_set: &ast::AttrSet,
    overrides: &mut PrincipalOverrideSpec,
) -> Result<(), CompileError> {
    for entry in override_set.attrpath_values() {
        let Some(attrpath) = entry.attrpath() else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        let segments: Option<Vec<String>> =
            attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect();
        let Some(segments) = segments else {
            continue;
        };
        let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["addRoles"] => overrides.add_roles = extract_string_list(&value)?,
            ["dropRoles"] => overrides.drop_roles = extract_string_list(&value)?,
            ["acls"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    for item in subset.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(scope_set))) =
                            (single_key(&item), item.value())
                        {
                            overrides.acls.insert(scope, extract_user_acl_override(&scope_set)?);
                        }
                    }
                }
            }
            ["acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    overrides
                        .acls
                        .insert((*scope).to_owned(), extract_user_acl_override(&scope_set)?);
                }
            }
            ["quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    overrides.quota = Some(quota);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_user_acl_override(
    scope_set: &ast::AttrSet,
) -> Result<UserAclOverrideSpec, CompileError> {
    let mut overrides = UserAclOverrideSpec::default();
    for entry in scope_set.attrpath_values() {
        let Some(key) = single_key(&entry) else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        match key.as_str() {
            "allow" => overrides.allow = extract_perm_list(&value)?,
            "deny" => overrides.deny = extract_perm_list(&value)?,
            _ => {}
        }
    }
    Ok(overrides)
}

fn extract_provider_spec(
    provider_domain: &str,
    provider_set: &ast::AttrSet,
) -> Result<RoadsProviderSpec, CompileError> {
    let mut spec = RoadsProviderSpec {
        domain: provider_domain.to_owned(),
        slot: 0,
        enabled: true,
        crl_fail_closed: true,
        max_crl_staleness_sec: 300,
        allowed_groups64_ceiling: Vec::new(),
        allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        default_roles: Vec::new(),
        claim_role_map: BTreeMap::new(),
        ceiling_quota: None,
    };

    for entry in provider_set.attrpath_values() {
        let Some(key) = single_key(&entry) else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        match key.as_str() {
            "slot" => {
                let raw = extract_u64(&value, "slot")?;
                spec.slot = u16::try_from(raw).map_err(|_| CompileError::InvalidHexValue {
                    field: "slot".to_owned(),
                    value: raw.to_string(),
                })?;
            }
            "enabled" => spec.enabled = extract_bool(&value).unwrap_or(true),
            "crlFailurePolicy" => {
                if let ast::Expr::Str(string) = value
                    && let Some(policy) = decode_simple_nix_str(&string)
                {
                    spec.crl_fail_closed = policy != "softGrace";
                }
            }
            "maxCrlStalenessSec" => {
                spec.max_crl_staleness_sec = extract_u64(&value, "maxCrlStalenessSec")? as u32;
            }
            "allowedGroups64Ceiling" => {
                spec.allowed_groups64_ceiling = extract_string_list(&value)?
            }
            "allowedPermCeiling" => spec.allowed_perm_ceiling = extract_perm_list(&value)?,
            "defaultRoles" => spec.default_roles = extract_string_list(&value)?,
            "ceilingQuota" => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    spec.ceiling_quota = Some(quota);
                }
            }
            "claimRoleMap" => {
                if let ast::Expr::AttrSet(claim_set) = value {
                    for claim_entry in claim_set.attrpath_values() {
                        if let (Some(hex_key), Some(role_value)) =
                            (single_key(&claim_entry), claim_entry.value())
                        {
                            let mask = parse_u64_dec_or_hex(&hex_key, "claimRoleMap")?;
                            if mask != 0 {
                                spec.claim_role_map.insert(mask, extract_string_list(&role_value)?);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(spec)
}

fn populate_scope_quota(
    scope_set: &ast::AttrSet,
    spec: &mut ScopeQuotaSpec,
) -> Result<(), CompileError> {
    for entry in scope_set.attrpath_values() {
        let Some(attrpath) = entry.attrpath() else { continue };
        let Some(value) = entry.value() else { continue };
        let segments: Option<Vec<String>> =
            attrpath.attrs().map(|attr| attr_segment_text(&attr)).collect();
        let Some(segments) = segments else { continue };
        let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["guardrailQuota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    spec.guardrail_quota = Some(quota);
                }
            }
            ["quota"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    spec.default_quota = Some(quota);
                }
            }
            ["roleQuotas"] => {
                if let ast::Expr::AttrSet(subset) = value {
                    for item in subset.attrpath_values() {
                        if let (Some(role), Some(ast::Expr::Str(string))) =
                            (single_key(&item), item.value())
                            && let Some(quota) = decode_simple_nix_str(&string)
                        {
                            spec.role_quotas.insert(role, quota);
                        }
                    }
                }
            }
            ["roleQuotas", role] => {
                if let ast::Expr::Str(string) = value
                    && let Some(quota) = decode_simple_nix_str(&string)
                {
                    spec.role_quotas.insert((*role).to_owned(), quota);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_quota_quantity(expr: &ast::Expr, field: &str) -> Result<u64, CompileError> {
    let raw = if let ast::Expr::Str(string) = expr {
        decode_simple_nix_str(string)
            .ok_or_else(|| CompileError::InvalidQuotaProfile(format!("{field}: interpolated string")))?
    } else {
        expr.syntax().text().to_string().trim().to_owned()
    };
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).map_err(|_| {
            CompileError::InvalidQuotaProfile(format!("{field}: invalid quantity `{raw}`"))
        });
    }
    parse_quantity(trimmed).map_err(|_| {
        CompileError::InvalidQuotaProfile(format!("{field}: invalid quantity `{raw}`"))
    })
}

fn extract_quota_profile(
    name: &str,
    profile_set: &ast::AttrSet,
) -> Result<QuotaProfile, CompileError> {
    let mut sustained_bps: Option<u64> = None;
    let mut burst_bytes: Option<u64> = None;
    let mut max_iops: Option<u64> = None;
    let mut max_fids: Option<u64> = None;
    let mut qos_class: Option<u8> = None;
    let mut flags = 0u8;
    for entry in profile_set.attrpath_values() {
        let Some(key) = single_key(&entry) else { continue };
        let Some(value) = entry.value() else { continue };
        let path = format!("quotaProfiles.{name}.{key}");
        match key.as_str() {
            "sustainedBps" => sustained_bps = Some(extract_quota_quantity(&value, &path)?),
            "burstBytes" => burst_bytes = Some(extract_quota_quantity(&value, &path)?),
            "maxIops" => max_iops = Some(extract_quota_quantity(&value, &path)?),
            "maxFids" => max_fids = Some(extract_quota_quantity(&value, &path)?),
            "qosClass" => {
                let parsed = if let ast::Expr::Str(string) = &value {
                    let text = decode_simple_nix_str(string).ok_or_else(|| {
                        CompileError::InvalidQuotaProfile(format!("{path}: interpolated string"))
                    })?;
                    parse_qos_class(&text)
                } else {
                    let raw = extract_u64(&value, &path)?;
                    if raw <= 3 { Ok(raw as u8) } else { Err(r9_rbac::QuotaError::InvalidQosClass) }
                };
                qos_class = Some(parsed.map_err(|_| {
                    CompileError::InvalidQuotaProfile(format!("{path}: invalid qos class"))
                })?);
            }
            "elastic" => {
                if extract_bool(&value).unwrap_or(false) {
                    flags |= r9_rbac::quota::QUOTA_FLAG_ELASTIC_BORROW;
                }
            }
            "hardReject" => {
                if extract_bool(&value).unwrap_or(false) {
                    flags |= r9_rbac::quota::QUOTA_FLAG_HARD_REJECT;
                }
            }
            "denyBulkOnCongestion" => {
                if extract_bool(&value).unwrap_or(false) {
                    flags |= r9_rbac::quota::QUOTA_FLAG_DENY_BULK_ON_CONGESTION;
                }
            }
            other => {
                return Err(CompileError::InvalidQuotaProfile(format!(
                    "quotaProfiles.{name}.{other} is not a quota profile field"
                )));
            }
        }
    }
    let sustained_bps = sustained_bps.ok_or_else(|| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.sustainedBps missing"))
    })?;
    let burst_bytes = burst_bytes.ok_or_else(|| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.burstBytes missing"))
    })?;
    let max_iops = max_iops.ok_or_else(|| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.maxIops missing"))
    })?;
    let max_fids = max_fids.ok_or_else(|| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.maxFids missing"))
    })?;
    let qos_class = qos_class.ok_or_else(|| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.qosClass missing"))
    })?;
    let burst_bytes = u32::try_from(burst_bytes).map_err(|_| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.burstBytes exceeds u32"))
    })?;
    let max_iops = u32::try_from(max_iops).map_err(|_| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.maxIops exceeds u32"))
    })?;
    let max_stateful_fids = u16::try_from(max_fids).map_err(|_| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name}.maxFids exceeds u16"))
    })?;
    let profile = QuotaProfile {
        sustained_bps,
        burst_bytes,
        max_iops,
        max_stateful_fids,
        qos_class,
        flags,
    };
    profile.validate().map_err(|_| {
        CompileError::InvalidQuotaProfile(format!("quotaProfiles.{name} failed validation"))
    })?;
    Ok(profile)
}

fn single_key(entry: &ast::AttrpathValue) -> Option<String> {
    let mut attrs = entry.attrpath()?.attrs();
    let first = attrs.next()?;
    if attrs.next().is_some() {
        return None;
    }
    attr_segment_text(&first)
}

fn extract_string_list(expr: &ast::Expr) -> Result<Vec<String>, CompileError> {
    let mut out = Vec::new();
    if let ast::Expr::List(list) = expr {
        for item in list.items() {
            if let ast::Expr::Str(string) = item
                && let Some(text) = decode_simple_nix_str(&string)
            {
                out.push(text);
            }
        }
    }
    Ok(out)
}

fn extract_perm_list(expr: &ast::Expr) -> Result<PermMask, CompileError> {
    let mut mask = PermMask::EMPTY;
    for name in extract_string_list(expr)? {
        mask = mask.union(parse_perm_name(&name)?);
    }
    Ok(mask)
}

fn extract_u64(expr: &ast::Expr, field: &str) -> Result<u64, CompileError> {
    let raw = expr.syntax().text().to_string();
    parse_u64_dec_or_hex(raw.trim(), field)
}

fn parse_u64_dec_or_hex(raw: &str, field: &str) -> Result<u64, CompileError> {
    let clean = raw.replace('_', "");
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| CompileError::InvalidHexValue {
            field: field.to_owned(),
            value: raw.to_owned(),
        })
    } else {
        clean.parse::<u64>().map_err(|_| CompileError::InvalidHexValue {
            field: field.to_owned(),
            value: raw.to_owned(),
        })
    }
}

fn extract_bool(expr: &ast::Expr) -> Option<bool> {
    match expr.syntax().text().to_string().trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_rbac::FEDERATED_UID_HIGH_BIT;

    const SAMPLE: &str = r#"
    # header
    { config, lib, ... }:
    {
      networking.domain = "acme.r9";
      mesh.rbac = {
        groups64 = { dev = 0; archive = 4; jv_tapeout = 12; gpu_infer = 13; secops = 5; };
        roles = {
          eng_base = {
            groups64 = [ "archive" "dev" ];
            acls."/n/fossil/docs" = { grant = [ "walk" "read" "stat" ]; };
          };
          silicon_eng = {
            includes = [ "eng_base" ];
            groups64 = [ "jv_tapeout" "gpu_infer" ];
            acls = {
              "/n/fossil/jv-tapeout" = {
                grant = [ "walk" "read" "write" "create" "stat" "lease_read" "lease_write" ];
              };
              "/n/fossil/jv-tapeout/frozen-gds" = { narrow = [ "write" "create" ]; };
            };
          };
          legal_freeze_hold = {
            acls."/n/fossil/jv-tapeout" = {
              guardrailDeny = [ "write" "append" "create" "remove" "wstat" "lease_write" ];
            };
          };
        };
        roadsProviders."litho-jv.roads" = {
          slot = 1;
          enabled = true;
          allowedGroups64Ceiling = [ "jv_tapeout" "gpu_infer" "archive" ];
          allowedPermCeiling = [ "walk" "read" "write" "create" "stat" "exec" "stream" ];
        };
        memberships = {
          silicon_eng = [ "local:1001" "litho-jv.roads:4011" ];
          legal_freeze_hold = [ "local:1001" ];
        };
        principalOverrides = {
          "litho-jv.roads:4011" = {
            acls."svc://gpu:compute" = { deny = [ "exec" "stream" ]; };
          };
        };
      };
    }
    "#;

    #[test]
    fn extracts_domain_and_compiles_stacked_policy() {
        assert_eq!(extract_domain_name(SAMPLE).as_deref(), Some("acme.r9"));
        let ir = compile_nix_to_ir("acme.r9", SAMPLE, None).expect("compile");
        assert_eq!(ir.role_names.len(), 3);
        assert_eq!(ir.providers.len(), 2);
        assert_eq!(ir.scopes[0].canon_path, "/");

        let larry = ir
            .principals
            .iter()
            .find(|principal| principal.provider_slot == 0 && principal.principal_uid == 1001)
            .unwrap();
        let jv = ir.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
        let idx = crate::rbac_wire::DecodedPolicySnapshot::from_ir(&ir);
        let perm = idx.eval_principal_perm(larry, jv.scope_id);
        assert!(perm.contains(PermMask::READ));
        assert!(!perm.contains(PermMask::WRITE));

        let fed = ir.principals.iter().find(|principal| principal.provider_slot == 1).unwrap();
        assert_ne!(fed.mapped_local_uid & FEDERATED_UID_HIGH_BIT, 0);
    }

    #[test]
    fn folds_anonymous_tier_zero_grants_under_their_ceiling() {
        let nix = r#"
        { mesh.rbac = {
            anonymous = {
              enable = true;
              permCeiling = [ "walk" "read" "stat" ];
              acls."/n/fossil/public" = {
                grant = [ "walk" "read" "write" ];
              };
            };
        }; }
        "#;
        let ir = compile_nix_to_ir("acme.r9", nix, None).unwrap();
        let snap = crate::rbac_wire::DecodedPolicySnapshot::from_ir(&ir);
        let policy = snap.to_decoded_policy();
        let index = r9_rbac::PolicyScopeIndex::new(&policy);
        let anonymous = policy.resolve_anonymous();
        let public = scope_id(&ir, "/n/fossil/public");
        let perm = anonymous.evaluate_scope(&index, public);
        assert!(perm.contains(PermMask::READ));
        assert!(!perm.contains(PermMask::WRITE));
    }

    fn scope_id(ir: &CompiledPolicyIr, path: &str) -> u16 {
        let wanted = normalize_scope_path(path);
        ir.scopes.iter().find(|scope| scope.canon_path == wanted).unwrap().scope_id
    }

    #[test]
    fn rejects_cyclic_includes() {
        let cyclic = r#"
        { mesh.rbac.roles = {
            alpha = { includes = [ "gamma" ]; };
            beta = { includes = [ "alpha" ]; };
            gamma = { includes = [ "beta" ]; };
        }; }
        "#;
        let error = compile_nix_to_ir("acme.r9", cyclic, None).unwrap_err();
        assert!(matches!(error, CompileError::CyclicRoleHierarchy(_)));
    }

    #[test]
    fn normalizes_dotdot_paths_and_bumps_stateless_epoch_on_guardrail_provider_and_anon_revocation()
    {
        assert_eq!(normalize_scope_path("/n//fossil/pub/../jv-tapeout/"), "/n/fossil/jv-tapeout");

        let v1 = r#"
        { mesh.rbac = {
            roles = {
              reader = { acls."/pub" = { grant = [ "walk" "read" ]; }; };
              hold = { acls."/pub" = { guardrailDeny = [ "read" ]; }; };
            };
            anonymous = {
              enable = true;
              permCeiling = [ "walk" "read" ];
              acls."/anon" = { grant = [ "walk" "read" ]; };
            };
            roadsProviders."partner.r9" = {
              slot = 1;
              enabled = true;
              allowedPermCeiling = [ "walk" "read" ];
              defaultRoles = [ "reader" ];
            };
            memberships = {
              reader = [ "local:1001" ];
            };
        }; }
        "#;
        let ir1 = compile_nix_to_ir("acme.r9", v1, None).unwrap();
        let snap1 = crate::rbac_wire::DecodedPolicySnapshot::from_ir(&ir1);

        // v2: add guardrail role `hold` to local:1001, disable partner.r9, and disable anonymous.
        let v2 = r#"
        { mesh.rbac = {
            roles = {
              reader = { acls."/pub" = { grant = [ "walk" "read" ]; }; };
              hold = { acls."/pub" = { guardrailDeny = [ "read" ]; }; };
            };
            anonymous = {
              enable = false;
              permCeiling = [ "walk" "read" ];
              acls."/anon" = { grant = [ "walk" "read" ]; };
            };
            roadsProviders."partner.r9" = {
              slot = 1;
              enabled = false;
              allowedPermCeiling = [ "walk" "read" ];
              defaultRoles = [ "reader" ];
            };
            memberships = {
              reader = [ "local:1001" ];
              hold = [ "local:1001" ];
            };
        }; }
        "#;
        let ir2 = compile_nix_to_ir("acme.r9", v2, Some(&snap1)).unwrap();
        let pub_epoch = ir2.scopes.iter().find(|s| s.canon_path == "/pub").unwrap().stateless_epoch;
        let anon_epoch =
            ir2.scopes.iter().find(|s| s.canon_path == "/anon").unwrap().stateless_epoch;
        assert_eq!(pub_epoch, 2, "cross-role guardrailDeny + provider disable must bump epoch");
        assert_eq!(anon_epoch, 2, "disabling anonymous tier-0 read must bump epoch");
    }
}
