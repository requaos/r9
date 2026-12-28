//! Nix RBAC model extraction, Kahn DAG folding, scope-tree folding and
//! per-scope `stateless` epoch differ against the canonical unified policy.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crypto::mac::hash_auth_domain;
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{Gid, RootPin, Uid};
use r9_rbac::membership::writer::IdSet64;
use r9_rbac::membership::{self, PolicyLimits, writer};
use r9_rbac::wire;
use r9_rbac::{
    ClaimRecord, DecodedPolicy, PermMask, PolicyScopeIndex, PolicyTables, PrincipalRecord,
    ProjectionRecord, ProviderRecord, QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile,
    QuotaProfileId, ScopeMode, ScopeRecord, ScopeRuleEntry, UserScopeOverride, parse_qos_class,
    parse_quantity,
};
use rnix::ast::{self, HasEntry};
use rowan::ast::AstNode;

use crate::rbac_cst::{attr_segment_text, decode_simple_nix_str, parse_checked, root_attrset};

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CompileError {
    Cst(String),
    UnknownGroupToken(String),
    InvalidGroupToken(String),
    RemovedField(String),
    UnknownPermFlag(String),
    UnknownRoleReference { context: String, role: String },
    UnknownProviderReference(String),
    InvalidPrincipalSpec(String),
    InvalidMappedUid(String),
    MissingMappedUid(String),
    DuplicateMappedUid(Uid),
    InvalidGroupClaim(String),
    InvalidProjection(String),
    InvalidScopeMode(String),
    InvalidPolicySeq(String),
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
            Self::UnknownGroupToken(token) => {
                write!(f, "unknown group token `{token}` (not a directory label or GID)")
            }
            Self::InvalidGroupToken(token) => {
                write!(f, "invalid group token `{token}`")
            }
            Self::RemovedField(field) => {
                write!(f, "retired RBAC configuration field `{field}` is not supported")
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
                "invalid principal `{spec}` (expected `local:<uid>` or `<roads_dom>:<uid>` with full-width decimal uid)"
            ),
            Self::InvalidMappedUid(message) => write!(f, "invalid mapped uid: {message}"),
            Self::MissingMappedUid(spec) => {
                write!(f, "foreign principal `{spec}` requires an explicit mappedUid")
            }
            Self::DuplicateMappedUid(uid) => {
                write!(f, "mapped uid `{uid}` is used by more than one principal")
            }
            Self::InvalidGroupClaim(message) => write!(f, "invalid group claim: {message}"),
            Self::InvalidProjection(message) => write!(f, "invalid projection: {message}"),
            Self::InvalidScopeMode(mode) => write!(f, "invalid scope mode `{mode}`"),
            Self::InvalidPolicySeq(message) => write!(f, "invalid policySeq: {message}"),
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
            Self::TooManyRoles(count) => write!(f, "too many roles: {count} exceeds 65534"),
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
    pub groups: Vec<String>,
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
pub struct GroupClaimSpec {
    pub gid: String,
    pub role: String,
    pub required: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RoadsProviderSpec {
    pub domain: String,
    pub slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub max_crl_staleness_sec: u32,
    pub group_ceiling: Vec<String>,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<String>,
    pub group_claims: Vec<GroupClaimSpec>,
    pub projections: Vec<(String, String)>,
    pub uid_mappings: BTreeMap<String, String>,
    pub ceiling_quota: Option<String>,
}

fn empty_provider(domain: &str) -> RoadsProviderSpec {
    RoadsProviderSpec {
        domain: domain.to_owned(),
        slot: 0,
        enabled: true,
        crl_fail_closed: true,
        max_crl_staleness_sec: 300,
        group_ceiling: Vec::new(),
        allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        default_roles: Vec::new(),
        group_claims: Vec::new(),
        projections: Vec::new(),
        uid_mappings: BTreeMap::new(),
        ceiling_quota: None,
    }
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
    pub mapped_uid: Option<String>,
    pub projected_groups: Option<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct ParsedRbacConfig {
    pub anonymous_enable: bool,
    pub anon_perm_ceiling: PermMask,
    pub anon_acls: BTreeMap<String, ScopeDeltaSpec>,
    pub local_group_ceiling: Vec<String>,
    pub local_group_claims: Vec<GroupClaimSpec>,
    pub roles: BTreeMap<String, RoleSpec>,
    pub providers: BTreeMap<String, RoadsProviderSpec>,
    pub memberships: BTreeMap<String, Vec<String>>,
    pub principal_overrides: BTreeMap<String, PrincipalOverrideSpec>,
    pub quota_profiles: BTreeMap<String, QuotaProfile>,
    pub scope_quotas: BTreeMap<String, ScopeQuotaSpec>,
    pub policy_seq: Option<u64>,
}

pub type CompiledProviderIr = ProviderRecord;
pub type CompiledClaimIr = ClaimRecord;
pub type CompiledScopeIr = ScopeRecord;
pub type CompiledScopeRoleRuleIr = ScopeRuleEntry;
pub type CompiledUserScopeOverrideIr = UserScopeOverride;
pub type CompiledPrincipalIr = PrincipalRecord;

pub use r9_rbac::{PRIN_FLAG_HAS_DROP_ROLES, PRIN_FLAG_HAS_EXPLICIT_ROLES};

/// The compiler's canonical intermediate representation.
#[derive(Clone, Debug)]
pub struct CompiledPolicyIr {
    pub domain_name: String,
    pub domain_hash: [u8; 16],
    pub anon_perm_ceiling: PermMask,
    pub anon_role: Option<u16>,
    pub role_names: Vec<String>,
    pub providers: Vec<CompiledProviderIr>,
    pub claims: Vec<CompiledClaimIr>,
    pub scopes: Vec<CompiledScopeIr>,
    pub scope_role_rules: Vec<CompiledScopeRoleRuleIr>,
    pub principals: Vec<CompiledPrincipalIr>,
    pub projections: Vec<ProjectionRecord>,
    pub quota: QuotaPolicy,
    pub quota_profile_names: Vec<String>,
    pub policy_seq: Option<u64>,
}

impl CompiledPolicyIr {
    pub fn policy_tables(&self) -> PolicyTables {
        PolicyTables {
            domain_hash: self.domain_hash,
            anon_perm_ceiling: self.anon_perm_ceiling,
            anon_role: self.anon_role,
            providers: self.providers.clone(),
            claims: self.claims.clone(),
            scopes: self.scopes.clone(),
            scope_role_rules: self.scope_role_rules.clone(),
            principals: self.principals.clone(),
            projections: self.projections.clone(),
            quota: self.quota.clone(),
        }
    }
}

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

pub use r9_rbac::wire::scope_path_hash64;

/// Detached R9US serving-domain `users` input for the offline membership compiler.
pub struct SignedUsers<'a> {
    pub domain: &'a str,
    pub body: &'a [u8],
    pub signature: &'a [u8],
    pub min_sequence: u64,
}

/// Return the verified directory sequence and the canonical `R9RBAC\0\0` image bound to it.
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
    prev_snapshot: Option<&DecodedPolicy>,
) -> Result<CompiledPolicyIr, CompileError> {
    compile_nix_to_ir_with_directory(domain_name, nix_src, prev_snapshot, None)
}

pub fn compile_nix_to_ir_with_directory(
    domain_name: &str,
    nix_src: &str,
    prev_snapshot: Option<&DecodedPolicy>,
    directory: Option<&VerifiedDirectory<'_>>,
) -> Result<CompiledPolicyIr, CompileError> {
    let parsed = extract_rbac_config_from_nix(nix_src)?;
    compile_parsed_config_with_directory(domain_name, &parsed, prev_snapshot, directory)
}

pub fn compile_parsed_config(
    domain_name: &str,
    cfg: &ParsedRbacConfig,
    prev_snapshot: Option<&DecodedPolicy>,
) -> Result<CompiledPolicyIr, CompileError> {
    compile_parsed_config_with_directory(domain_name, cfg, prev_snapshot, None)
}

pub fn compile_parsed_config_with_directory(
    domain_name: &str,
    cfg: &ParsedRbacConfig,
    prev_snapshot: Option<&DecodedPolicy>,
    directory: Option<&VerifiedDirectory<'_>>,
) -> Result<CompiledPolicyIr, CompileError> {
    let domain_hash = hash_auth_domain(domain_name);

    let resolve_group = |token: &str| -> Result<Gid, CompileError> {
        resolve_group_token(token, directory)
    };
    let resolve_set = |tokens: &[String]| -> Result<IdSet64, CompileError> {
        resolve_group_set(tokens, directory)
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
    let mut role_groups: Vec<IdSet64> = vec![IdSet64::new(); num_roles];
    let mut matrix: BTreeMap<(u16, u16), (PermMask, PermMask)> = BTreeMap::new();
    let mut scope_modes = vec![ScopeMode::PosixGroupSet; ordered_paths.len()];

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
        let mut groups = resolve_set(&role.groups)?;
        for &parent in &parents_of[role_id as usize] {
            ancestors.extend(ancestor_closure[parent as usize].iter().copied());
            groups = groups.union(&role_groups[parent as usize]);
        }
        ancestor_closure[role_id as usize] = ancestors;
        role_groups[role_id as usize] = groups;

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

    let new_anon_ceiling =
        if cfg.anonymous_enable { cfg.anon_perm_ceiling } else { PermMask::EMPTY };
    let mut anon_deltas: BTreeMap<u16, &ScopeDeltaSpec> = BTreeMap::new();
    for (path, delta) in &cfg.anon_acls {
        anon_deltas.insert(scope_id_by_path[normalize_scope_path(path).as_str()], delta);
    }
    let mut anon_matrix: BTreeMap<u16, (PermMask, PermMask)> = BTreeMap::new();
    let mut anon_scope_rules: Vec<(u16, PermMask, PermMask)> = Vec::new();
    if cfg.anonymous_enable {
        for &(scope_id, parent_scope) in &scope_topo {
            let delta = anon_deltas.get(&scope_id).copied();
            let replace_parent = delta.is_some_and(|d| d.replace_parent_scope);
            let (ancestor_scope_allow, ancestor_scope_guard) = match parent_scope {
                Some(parent) if !replace_parent => anon_matrix
                    .get(&parent)
                    .copied()
                    .unwrap_or((PermMask::EMPTY, PermMask::EMPTY)),
                Some(parent) => {
                    let (_, guard) = anon_matrix
                        .get(&parent)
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
                anon_matrix.insert(scope_id, (effective_allow, effective_guard));
                anon_scope_rules.push((scope_id, effective_allow, effective_guard));
            }
        }
    }
    let anon_role = if anon_scope_rules.is_empty() {
        None
    } else {
        if num_roles >= 0xFFFF {
            return Err(CompileError::TooManyRoles(num_roles + 1));
        }
        let anon_id = num_roles as u16;
        for &(scope_id, allow, guard) in &anon_scope_rules {
            matrix.insert((scope_id, anon_id), (allow, guard));
        }
        Some(anon_id)
    };

    for overrides in cfg.principal_overrides.values() {
        for raw_path in overrides.acls.keys() {
            let scope_id = scope_id_by_path[normalize_scope_path(raw_path).as_str()];
            if scope_modes[scope_id as usize] == ScopeMode::PosixGroupSet {
                scope_modes[scope_id as usize] = ScopeMode::ExplicitAcl;
            }
        }
    }

    let mut seen_slots = BTreeSet::new();
    let mut provider_slot_by_name: BTreeMap<String, u16> = BTreeMap::new();
    provider_slot_by_name.insert("local".to_owned(), 0);
    provider_slot_by_name.insert(domain_name.to_owned(), 0);

    let mut claims: Vec<ClaimRecord> = Vec::new();
    let mut claim_groups_by_provider: BTreeMap<u16, IdSet64> = BTreeMap::new();
    let mut all_claim_groups = IdSet64::new();
    let add_claim = |claims: &mut Vec<ClaimRecord>,
                     claim_groups_by_provider: &mut BTreeMap<u16, IdSet64>,
                     all_claim_groups: &mut IdSet64,
                     provider_slot: u16,
                     spec: &GroupClaimSpec,
                     role_id_by_name: &BTreeMap<&str, u16>,
                     ancestor_closure: &[BTreeSet<u16>],
                     role_groups: &[IdSet64],
                     context: &str|
     -> Result<(), CompileError> {
        let gid = resolve_group(&spec.gid)?;
        let required = resolve_set(&spec.required)?;
        if required.contains(gid.0) {
            return Err(CompileError::InvalidGroupClaim(format!(
                "{context}: gid `{}` must not occur in required",
                spec.gid
            )));
        }
        let &role_id = role_id_by_name.get(spec.role.as_str()).ok_or_else(|| {
            CompileError::UnknownRoleReference {
                context: context.to_owned(),
                role: spec.role.clone(),
            }
        })?;
        let mut extra = IdSet64::new();
        extra.insert(gid.0);
        for id in required.iter() {
            extra.insert(id);
        }
        *all_claim_groups = all_claim_groups.union(&extra);
        let entry = claim_groups_by_provider.entry(provider_slot).or_default();
        *entry = entry.union(&extra);
        for &closed in &ancestor_closure[role_id as usize] {
            claims.push(ClaimRecord {
                provider_slot,
                role_id: closed,
                gid,
                required: required.clone(),
            });
            let entry = claim_groups_by_provider.entry(provider_slot).or_default();
            *entry = entry.union(&role_groups[closed as usize]);
        }
        Ok(())
    };

    let mut providers = Vec::with_capacity(1 + cfg.providers.len());
    let mut provider_default_roles: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
    let mut projections: Vec<ProjectionRecord> = Vec::new();

    for spec in cfg.providers.values() {
        if spec.slot == 0 {
            return Err(CompileError::ProviderSlotZeroReserved(spec.domain.clone()));
        }
        if !seen_slots.insert(spec.slot) {
            return Err(CompileError::DuplicateProviderSlot(spec.slot));
        }
        provider_slot_by_name.insert(spec.domain.clone(), spec.slot);

        let mut default_closed = BTreeSet::new();
        for role_name in &spec.default_roles {
            let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("roadsProviders.{}.defaultRoles", spec.domain),
                    role: role_name.clone(),
                }
            })?;
            default_closed.extend(ancestor_closure[role_id as usize].iter().copied());
        }
        provider_default_roles.insert(spec.slot, default_closed.into_iter().collect());

        for claim in &spec.group_claims {
            add_claim(
                &mut claims,
                &mut claim_groups_by_provider,
                &mut all_claim_groups,
                spec.slot,
                claim,
                &role_id_by_name,
                &ancestor_closure,
                &role_groups,
                &format!("roadsProviders.{}.groupClaims", spec.domain),
            )?;
        }

        for (origin_token, serving_token) in &spec.projections {
            let origin = resolve_group(origin_token)?;
            let serving = resolve_group(serving_token)?;
            projections.push(ProjectionRecord {
                provider_slot: spec.slot,
                origin_gid: origin,
                serving_gid: serving,
            });
        }

        let group_ceiling = resolve_set(&spec.group_ceiling)?;
        providers.push(ProviderRecord {
            provider_slot: spec.slot,
            enabled: spec.enabled,
            crl_fail_closed: spec.crl_fail_closed,
            provider_domain_hash: hash_auth_domain(&spec.domain),
            group_ceiling,
            allowed_perm_ceiling: spec.allowed_perm_ceiling,
            default_roles: provider_default_roles[&spec.slot].clone(),
            max_crl_staleness_sec: spec.max_crl_staleness_sec,
        });
    }

    for claim in &cfg.local_group_claims {
        add_claim(
            &mut claims,
            &mut claim_groups_by_provider,
            &mut all_claim_groups,
            0,
            claim,
            &role_id_by_name,
            &ancestor_closure,
            &role_groups,
            "mesh.rbac.groupClaims",
        )?;
    }

    let local_ceiling = if cfg.local_group_ceiling.is_empty() {
        let mut ceiling = IdSet64::new();
        for groups in &role_groups {
            ceiling = ceiling.union(groups);
        }
        ceiling.union(&all_claim_groups)
    } else {
        resolve_set(&cfg.local_group_ceiling)?
    };
    providers.push(ProviderRecord {
        provider_slot: 0,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: domain_hash,
        group_ceiling: local_ceiling,
        allowed_perm_ceiling: PermMask::ALL_V1,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    });
    providers.sort_by_key(|provider| provider.provider_slot);

    claims.sort_by_key(|claim| (claim.provider_slot, claim.gid.0, claim.role_id));
    let mut deduped_claims: Vec<ClaimRecord> = Vec::with_capacity(claims.len());
    for claim in claims {
        if let Some(last) = deduped_claims.last()
            && (last.provider_slot, last.gid.0, last.role_id)
                == (claim.provider_slot, claim.gid.0, claim.role_id)
        {
            if last.required.len() != claim.required.len()
                || !last.required.iter().eq(claim.required.iter())
            {
                return Err(CompileError::InvalidGroupClaim(format!(
                    "conflicting claim rows for slot {} gid {} role {}",
                    claim.provider_slot, claim.gid.0, claim.role_id
                )));
            }
            continue;
        }
        deduped_claims.push(claim);
    }
    let claims = deduped_claims;

    projections.sort_by_key(|projection| (projection.provider_slot, projection.origin_gid.0));
    if projections.windows(2).any(|window| {
        (window[0].provider_slot, window[0].origin_gid.0)
            == (window[1].provider_slot, window[1].origin_gid.0)
    }) {
        return Err(CompileError::InvalidProjection(
            "duplicate (provider, origin gid) projection".to_owned(),
        ));
    }

    let parse_principal_key = |spec: &str| -> Result<(u16, Uid), CompileError> {
        let (domain_part, uid_part) = spec
            .split_once(':')
            .ok_or_else(|| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        if uid_part.contains(':') {
            return Err(CompileError::InvalidPrincipalSpec(spec.to_owned()));
        }
        let &slot = provider_slot_by_name
            .get(domain_part)
            .ok_or_else(|| CompileError::UnknownProviderReference(domain_part.to_owned()))?;
        let uid: Uid = uid_part
            .parse()
            .map_err(|_| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        Ok((slot, uid))
    };

    let mut profiles = vec![QuotaProfile::unlimited(), QuotaProfile::default_anon()];
    let mut quota_profile_names = vec!["unlimited".to_owned(), "defaultAnon".to_owned()];
    let mut profile_ids: BTreeMap<String, QuotaProfileId> = BTreeMap::new();
    profile_ids.insert("unlimited".to_owned(), QuotaProfileId::UNLIMITED);
    profile_ids.insert("defaultAnon".to_owned(), QuotaProfileId::DEFAULT_ANON);
    for (name, profile) in &cfg.quota_profiles {
        if profiles.len() >= r9_rbac::MAX_QUOTA_PROFILES {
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

    let mut raw_principal_roles: BTreeMap<(u16, Uid), BTreeSet<u16>> = BTreeMap::new();
    let mut all_principals: BTreeSet<(u16, Uid)> = BTreeSet::new();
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
            all_principals.insert(key);
        }
    }
    let mut parsed_overrides: BTreeMap<(u16, Uid), &PrincipalOverrideSpec> = BTreeMap::new();
    for (spec, overrides) in &cfg.principal_overrides {
        let key = parse_principal_key(spec)?;
        all_principals.insert(key);
        parsed_overrides.insert(key, overrides);
    }

    let provider_by_slot: BTreeMap<u16, &ProviderRecord> =
        providers.iter().map(|p| (p.provider_slot, p)).collect();
    let provider_specs: BTreeMap<u16, &RoadsProviderSpec> =
        cfg.providers.values().map(|p| (p.slot, p)).collect();

    let mut mapped_owner: BTreeMap<u64, (u16, Uid)> = BTreeMap::new();
    let mut slot0_uids: BTreeSet<u64> = BTreeSet::new();
    for &(slot, uid) in &all_principals {
        if slot == 0 {
            slot0_uids.insert(uid.get());
        }
    }

    let mut principals = Vec::with_capacity(all_principals.len());
    for (slot, uid) in all_principals {
        let provider = provider_by_slot[&slot];
        let override_spec = parsed_overrides.get(&(slot, uid)).copied();
        let mapped_uid = if slot == 0 {
            uid
        } else {
            let from_override = override_spec
                .and_then(|spec| spec.mapped_uid.as_deref())
                .map(|text| parse_uid_text(text, "principalOverrides.mappedUid"))
                .transpose()?;
            let from_provider = provider_specs.get(&slot).and_then(|spec| {
                spec.uid_mappings.get(&uid.to_string()).map(String::as_str)
            });
            let mapped = match (from_override, from_provider) {
                (Some(value), _) => value,
                (None, Some(text)) => parse_uid_text(text, "provider.mappings")?,
                (None, None) => {
                    return Err(CompileError::MissingMappedUid(format!(
                        "{}:{uid}",
                        provider_specs
                            .get(&slot)
                            .map(|spec| spec.domain.as_str())
                            .unwrap_or("foreign")
                    )));
                }
            };
            if slot0_uids.contains(&mapped.get()) {
                return Err(CompileError::InvalidMappedUid(format!(
                    "foreign mappedUid {mapped} collides with a local uid"
                )));
            }
            mapped
        };
        if mapped_owner.insert(mapped_uid.get(), (slot, uid)).is_some() {
            return Err(CompileError::DuplicateMappedUid(mapped_uid));
        }

        let mut seed_roles: BTreeSet<u16> = BTreeSet::new();
        let has_drop = override_spec.is_some_and(|spec| !spec.drop_roles.is_empty());
        if !has_drop {
            seed_roles.extend(provider.default_roles.iter().copied());
        }
        if let Some(explicit) = raw_principal_roles.get(&(slot, uid)) {
            seed_roles.extend(explicit.iter().copied());
        }
        let mut flags = 0u16;
        let mut overrides_ir = Vec::new();
        if let Some(overrides) = override_spec {
            for role_name in &overrides.add_roles {
                let &role_id = role_id_by_name.get(role_name.as_str()).ok_or_else(|| {
                    CompileError::UnknownRoleReference {
                        context: format!("principalOverrides.{slot}:{uid}.addRoles"),
                        role: role_name.clone(),
                    }
                })?;
                seed_roles.insert(role_id);
            }
            if has_drop {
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
        if let Some(overrides) = override_spec {
            for role_name in &overrides.drop_roles {
                if let Some(&role_id) = role_id_by_name.get(role_name.as_str()) {
                    closed_roles.remove(&role_id);
                }
            }
        }
        if !closed_roles.is_empty() {
            flags |= PRIN_FLAG_HAS_EXPLICIT_ROLES;
        }

        let mut projected = IdSet64::new();
        for &role in &closed_roles {
            projected = projected.union(&role_groups[role as usize]);
        }
        if let Some(extra) = override_spec.and_then(|spec| spec.projected_groups.as_ref()) {
            projected = projected.union(&resolve_set(extra)?);
        }
        if let Some(claim_groups) = claim_groups_by_provider.get(&slot) {
            projected = projected.union(claim_groups);
        }
        projected = projected.intersection(&provider.group_ceiling);

        principals.push(PrincipalRecord {
            provider_slot: slot,
            flags,
            uid,
            mapped_uid,
            projected_groups: projected,
            active_roles: closed_roles.into_iter().collect(),
            overrides: overrides_ir,
        });
    }
    principals.sort_by_key(|principal| (principal.provider_slot, principal.uid.get()));

    let mut quota_bindings: Vec<QuotaBinding> = Vec::new();
    for (role_name, role) in &cfg.roles {
        if let Some(quota_name) = &role.quota {
            let role_id = role_id_by_name[role_name.as_str()];
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::RoleDefault,
                scope_present: false,
                scope_id: 0,
                provider_slot: 0,
                role_id,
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
                scope_present: true,
                scope_id,
                provider_slot: 0,
                role_id: 0,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
        if let Some(quota_name) = &spec.default_quota {
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::ScopeDefault,
                scope_present: true,
                scope_id,
                provider_slot: 0,
                role_id: 0,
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
                scope_present: true,
                scope_id,
                provider_slot: 0,
                role_id,
                principal_uid: 0,
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    for provider in cfg.providers.values() {
        if let Some(quota_name) = &provider.ceiling_quota {
            quota_bindings.push(QuotaBinding {
                kind: QuotaBindingKind::ProviderCeiling,
                scope_present: false,
                scope_id: 0,
                provider_slot: provider.slot,
                role_id: 0,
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
                scope_present: false,
                scope_id: 0,
                provider_slot: slot,
                role_id: 0,
                principal_uid: uid.get(),
                quota_id: resolve_quota_id(quota_name)?,
            });
        }
    }
    quota_bindings.sort_by_key(QuotaBinding::selector_key);
    let quota = QuotaPolicy { profiles, bindings: quota_bindings };
    quota
        .validate()
        .map_err(|error| CompileError::InvalidQuotaProfile(format!("{error:?}")))?;

    let scope_role_rules: Vec<ScopeRuleEntry> = matrix
        .into_iter()
        .map(|((scope_id, role_id), (allow, guard_deny))| ScopeRuleEntry {
            scope_id,
            role_id,
            allow,
            guard_deny,
        })
        .collect();

    let provisional_scopes: Vec<ScopeRecord> = ordered_paths
        .iter()
        .enumerate()
        .map(|(index, canon_path)| ScopeRecord {
            scope_id: index as u16,
            parent_scope_id: scope_topo[index].1.unwrap_or(0),
            canon_path: canon_path.clone(),
            path_hash64: wire::scope_path_hash64(&domain_hash, canon_path),
            scope_mode: scope_modes[index],
            stateless_epoch: 1,
            flags: 0,
        })
        .collect();
    let candidate_ir = CompiledPolicyIr {
        domain_name: domain_name.to_owned(),
        domain_hash,
        anon_perm_ceiling: new_anon_ceiling,
        anon_role,
        role_names: role_names.clone(),
        providers: providers.clone(),
        claims,
        scopes: provisional_scopes,
        scope_role_rules: scope_role_rules.clone(),
        principals: principals.clone(),
        projections,
        quota,
        quota_profile_names,
        policy_seq: cfg.policy_seq,
    };
    let stateless_epochs =
        compute_next_stateless_epochs(&ordered_paths, &scope_topo, &candidate_ir, prev_snapshot);

    let mut ir = candidate_ir;
    for (index, scope) in ir.scopes.iter_mut().enumerate() {
        scope.stateless_epoch = stateless_epochs[index];
    }
    Ok(ir)
}

fn resolve_group_token(
    token: &str,
    directory: Option<&VerifiedDirectory<'_>>,
) -> Result<Gid, CompileError> {
    if token.is_empty() {
        return Err(CompileError::InvalidGroupToken(token.to_owned()));
    }
    if token.bytes().all(|byte| byte.is_ascii_digit()) {
        return token
            .parse::<Gid>()
            .map_err(|_| CompileError::InvalidGroupToken(token.to_owned()));
    }
    let directory = directory.ok_or_else(|| CompileError::UnknownGroupToken(token.to_owned()))?;
    directory
        .groups()
        .iter()
        .find_map(|(gid, name)| (*name == token).then_some(*gid))
        .ok_or_else(|| CompileError::UnknownGroupToken(token.to_owned()))
}

fn resolve_group_set(
    tokens: &[String],
    directory: Option<&VerifiedDirectory<'_>>,
) -> Result<IdSet64, CompileError> {
    let mut ids = Vec::with_capacity(tokens.len());
    for token in tokens {
        ids.push(resolve_group_token(token, directory)?.0);
    }
    ids.sort_unstable();
    ids.dedup();
    IdSet64::from_sorted_unique(&ids)
        .map_err(|_| CompileError::InvalidGroupToken(format!("invalid group set {tokens:?}")))
}

fn parse_uid_text(text: &str, field: &str) -> Result<Uid, CompileError> {
    text.parse::<Uid>()
        .map_err(|_| CompileError::InvalidMappedUid(format!("{field} `{text}`")))
}

fn eval_ir_roles(
    ir: &CompiledPolicyIr,
    roles: &[u16],
    overrides: &[UserScopeOverride],
    scope_id: u16,
    ceiling: PermMask,
) -> PermMask {
    let mut allow = PermMask::EMPTY;
    let mut guard = PermMask::EMPTY;
    for &role in roles {
        if let Ok(index) = ir
            .scope_role_rules
            .binary_search_by_key(&(scope_id, role), |r| (r.scope_id, r.role_id))
        {
            let rule = &ir.scope_role_rules[index];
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

fn eval_ir_principal_perm(
    ir: &CompiledPolicyIr,
    principal: &PrincipalRecord,
    scope_id: u16,
) -> PermMask {
    let ceiling = ir
        .providers
        .iter()
        .find(|provider| provider.provider_slot == principal.provider_slot)
        .map_or(PermMask::EMPTY, |provider| {
            if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY }
        });
    eval_ir_roles(ir, &principal.active_roles, &principal.overrides, scope_id, ceiling)
}

fn eval_ir_anonymous(ir: &CompiledPolicyIr, scope_id: u16) -> PermMask {
    let roles: Vec<u16> = ir.anon_role.into_iter().collect();
    eval_ir_roles(ir, &roles, &[], scope_id, ir.anon_perm_ceiling)
}

fn compute_next_stateless_epochs(
    ordered_paths: &[String],
    scope_topo: &[(u16, Option<u16>)],
    candidate_ir: &CompiledPolicyIr,
    previous: Option<&DecodedPolicy>,
) -> Vec<u16> {
    let count = ordered_paths.len();
    let Some(previous) = previous else {
        return vec![1u16; count];
    };

    let old_idx = PolicyScopeIndex::new(previous);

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

        for old_principal in &previous.principals {
            let old_had_read = previous
                .eval_principal_perm(old_principal, old_scope_id)
                .contains(PermMask::READ);
            if !old_had_read {
                continue;
            }
            let still_has_read = candidate_ir
                .principals
                .iter()
                .find(|principal| {
                    principal.provider_slot == old_principal.provider_slot
                        && principal.uid == old_principal.uid
                })
                .is_some_and(|principal| {
                    eval_ir_principal_perm(candidate_ir, principal, new_scope_id)
                        .contains(PermMask::READ)
                });
            if !still_has_read {
                read_narrowed[index] = true;
                break;
            }
        }

        if !read_narrowed[index]
            && previous
                .resolve_anonymous()
                .evaluate_scope(&old_idx, old_scope_id)
                .contains(PermMask::READ)
            && !eval_ir_anonymous(candidate_ir, new_scope_id).contains(PermMask::READ)
        {
            read_narrowed[index] = true;
        }

        if !read_narrowed[index] {
            'prov: for old_prov in &previous.providers {
                let old_ceiling = if old_prov.enabled {
                    old_prov.allowed_perm_ceiling
                } else {
                    PermMask::EMPTY
                };
                let old_default_had = {
                    let mut allow = PermMask::EMPTY;
                    let mut guard = PermMask::EMPTY;
                    for &role in &old_prov.default_roles {
                        if let Ok(idx) = previous
                            .scope_role_rules
                            .binary_search_by_key(&(old_scope_id, role), |r| {
                                (r.scope_id, r.role_id)
                            })
                        {
                            let rule = &previous.scope_role_rules[idx];
                            allow = allow.union(rule.allow);
                            guard = guard.union(rule.guard_deny);
                        }
                    }
                    allow.difference(guard).intersect(old_ceiling).contains(PermMask::READ)
                };
                let old_claims_had = {
                    let mut allow = PermMask::EMPTY;
                    let mut guard = PermMask::EMPTY;
                    for claim in &previous.claims {
                        if claim.provider_slot == old_prov.provider_slot
                            && let Ok(idx) = previous
                                .scope_role_rules
                                .binary_search_by_key(&(old_scope_id, claim.role_id), |r| {
                                    (r.scope_id, r.role_id)
                                })
                        {
                            let rule = &previous.scope_role_rules[idx];
                            allow = allow.union(rule.allow);
                            guard = guard.union(rule.guard_deny);
                        }
                    }
                    allow.difference(guard).intersect(old_ceiling).contains(PermMask::READ)
                };
                if !(old_default_had || old_claims_had) {
                    continue;
                }
                let new_prov = candidate_ir
                    .providers
                    .iter()
                    .find(|provider| provider.provider_slot == old_prov.provider_slot);
                let Some(new_prov) = new_prov else {
                    read_narrowed[index] = true;
                    break 'prov;
                };
                let new_ceiling = if new_prov.enabled {
                    new_prov.allowed_perm_ceiling
                } else {
                    PermMask::EMPTY
                };
                let new_default_read = eval_ir_roles(
                    candidate_ir,
                    &new_prov.default_roles,
                    &[],
                    new_scope_id,
                    new_ceiling,
                )
                .contains(PermMask::READ);
                let new_claim_roles: Vec<u16> = candidate_ir
                    .claims
                    .iter()
                    .filter(|claim| claim.provider_slot == old_prov.provider_slot)
                    .map(|claim| claim.role_id)
                    .collect();
                let new_claims_read = eval_ir_roles(
                    candidate_ir,
                    &new_claim_roles,
                    &[],
                    new_scope_id,
                    new_ceiling,
                )
                .contains(PermMask::READ);
                if (old_default_had && !new_default_read)
                    || (old_claims_had && !new_claims_read)
                {
                    read_narrowed[index] = true;
                    break 'prov;
                }
            }
        }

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
        anonymous_enable: true,
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        anon_acls: BTreeMap::new(),
        local_group_ceiling: Vec::new(),
        local_group_claims: Vec::new(),
        roles: BTreeMap::new(),
        providers: BTreeMap::new(),
        memberships: BTreeMap::new(),
        principal_overrides: BTreeMap::new(),
        quota_profiles: BTreeMap::new(),
        scope_quotas: BTreeMap::new(),
        policy_seq: None,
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

fn provider_entry_mut<'a>(
    cfg: &'a mut ParsedRbacConfig,
    domain: &str,
) -> &'a mut RoadsProviderSpec {
    cfg.providers.entry(domain.to_owned()).or_insert_with(|| empty_provider(domain))
}

fn apply_provider_field(
    cfg: &mut ParsedRbacConfig,
    provider_domain: &str,
    key: &str,
    value: &ast::Expr,
) -> Result<(), CompileError> {
    match key {
        "slot" => {
            let raw = extract_u64(value, "slot")?;
            let slot = u16::try_from(raw).map_err(|_| CompileError::InvalidHexValue {
                field: "slot".to_owned(),
                value: raw.to_string(),
            })?;
            if slot == 0 {
                return Err(CompileError::ProviderSlotZeroReserved(provider_domain.to_owned()));
            }
            provider_entry_mut(cfg, provider_domain).slot = slot;
        }
        "enabled" => {
            provider_entry_mut(cfg, provider_domain).enabled =
                extract_bool(value).unwrap_or(true);
        }
        "crlFailurePolicy" => {
            if let ast::Expr::Str(string) = value
                && let Some(policy) = decode_simple_nix_str(string)
            {
                provider_entry_mut(cfg, provider_domain).crl_fail_closed = policy != "softGrace";
            }
        }
        "maxCrlStalenessSec" => {
            let raw = extract_u64(value, "maxCrlStalenessSec")?;
            let value = u32::try_from(raw).map_err(|_| CompileError::InvalidHexValue {
                field: "maxCrlStalenessSec".to_owned(),
                value: raw.to_string(),
            })?;
            provider_entry_mut(cfg, provider_domain).max_crl_staleness_sec = value;
        }
        "groupCeiling" => {
            provider_entry_mut(cfg, provider_domain).group_ceiling = extract_string_list(value)?;
        }
        "allowedGroups64Ceiling" => {
            return Err(CompileError::RemovedField(format!(
                "roadsProviders.{provider_domain}.allowedGroups64Ceiling"
            )));
        }
        "allowedPermCeiling" => {
            provider_entry_mut(cfg, provider_domain).allowed_perm_ceiling =
                extract_perm_list(value)?;
        }
        "defaultRoles" => {
            provider_entry_mut(cfg, provider_domain).default_roles = extract_string_list(value)?;
        }
        "ceilingQuota" => {
            if let ast::Expr::Str(string) = value
                && let Some(quota) = decode_simple_nix_str(string)
            {
                provider_entry_mut(cfg, provider_domain).ceiling_quota = Some(quota);
            }
        }
        "groupClaims" => {
            if let ast::Expr::AttrSet(claim_set) = value {
                provider_entry_mut(cfg, provider_domain).group_claims =
                    parse_group_claims(claim_set)?;
            } else {
                return Err(CompileError::InvalidGroupClaim(format!(
                    "roadsProviders.{provider_domain}.groupClaims must be an attrset"
                )));
            }
        }
        "claimRoleMap" => {
            return Err(CompileError::RemovedField(format!(
                "roadsProviders.{provider_domain}.claimRoleMap"
            )));
        }
        "projections" => {
            provider_entry_mut(cfg, provider_domain).projections =
                parse_projections(value)?;
        }
        "mappings" => {
            provider_entry_mut(cfg, provider_domain).uid_mappings =
                parse_uid_mappings(value, provider_domain)?;
        }
        _ => {}
    }
    Ok(())
}

fn merge_provider(existing: &mut RoadsProviderSpec, parsed: RoadsProviderSpec) {
    if parsed.slot != 0 {
        existing.slot = parsed.slot;
    }
    if !parsed.enabled {
        existing.enabled = false;
    }
    if !parsed.crl_fail_closed {
        existing.crl_fail_closed = false;
    }
    if parsed.max_crl_staleness_sec != 300 {
        existing.max_crl_staleness_sec = parsed.max_crl_staleness_sec;
    }
    if !parsed.group_ceiling.is_empty() {
        existing.group_ceiling = parsed.group_ceiling;
    }
    if parsed.allowed_perm_ceiling != existing.allowed_perm_ceiling {
        existing.allowed_perm_ceiling = parsed.allowed_perm_ceiling;
    }
    if !parsed.default_roles.is_empty() {
        existing.default_roles = parsed.default_roles;
    }
    if !parsed.group_claims.is_empty() {
        existing.group_claims = parsed.group_claims;
    }
    if !parsed.projections.is_empty() {
        existing.projections = parsed.projections;
    }
    if !parsed.uid_mappings.is_empty() {
        existing.uid_mappings = parsed.uid_mappings;
    }
    if parsed.ceiling_quota.is_some() {
        existing.ceiling_quota = parsed.ceiling_quota;
    }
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
            ["mesh", "rbac", "groups64", ..] => {
                return Err(CompileError::RemovedField("mesh.rbac.groups64".to_owned()));
            }
            ["mesh", "rbac", "allowedGroups64Ceiling", ..] => {
                return Err(CompileError::RemovedField(
                    "mesh.rbac.allowedGroups64Ceiling".to_owned(),
                ));
            }
            ["mesh", "rbac", "policySeq"] => {
                let ast::Expr::Str(string) = value else {
                    return Err(CompileError::InvalidPolicySeq(
                        "must be a canonical unsigned decimal string".to_owned(),
                    ));
                };
                let text = decode_simple_nix_str(&string)
                    .ok_or_else(|| CompileError::InvalidPolicySeq("interpolated string".to_owned()))?;
                let seq = parse_canonical_u64(&text)
                    .map_err(|_| CompileError::InvalidPolicySeq(format!("`{text}`")))?;
                cfg.policy_seq = Some(seq);
            }
            ["mesh", "rbac", "groupCeiling"] => {
                cfg.local_group_ceiling = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "groupClaims"] => {
                if let ast::Expr::AttrSet(claim_set) = value {
                    cfg.local_group_claims = parse_group_claims(&claim_set)?;
                } else {
                    return Err(CompileError::InvalidGroupClaim(
                        "mesh.rbac.groupClaims must be an attrset".to_owned(),
                    ));
                }
            }
            ["mesh", "rbac", "groupClaims", gid] => {
                parse_claim_value(gid, &value, &mut cfg.local_group_claims)?;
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
            ["mesh", "rbac", "roles", role_name, "groups64", ..] => {
                return Err(CompileError::RemovedField(format!(
                    "mesh.rbac.roles.{role_name}.groups64"
                )));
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
            ["mesh", "rbac", "federation", "providers", provider_domain]
            | ["mesh", "rbac", "roadsProviders", provider_domain] => {
                if let ast::Expr::AttrSet(provider_set) = value {
                    let parsed = extract_provider_spec(provider_domain, &provider_set)?;
                    match cfg.providers.get_mut(*provider_domain) {
                        Some(existing) => merge_provider(existing, parsed),
                        None => {
                            cfg.providers.insert((*provider_domain).to_owned(), parsed);
                        }
                    }
                }
            }
            ["mesh", "rbac", "federation", "providers", provider_domain, field]
            | ["mesh", "rbac", "roadsProviders", provider_domain, field] => {
                apply_provider_field(cfg, provider_domain, field, &value)?;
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
            ["mesh", "rbac", "roles", role_name, "groups"] => {
                let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                role.groups = extract_string_list(&value)?;
            }
            ["mesh", "rbac", "roles", role_name, "acls", scope] => {
                if let ast::Expr::AttrSet(scope_set) = value {
                    let role = cfg.roles.entry((*role_name).to_owned()).or_default();
                    role.acls.insert((*scope).to_owned(), extract_scope_delta(&scope_set)?);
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
            ["mesh", "rbac", "principalOverrides", principal, "mappedUid"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(mapped) = decode_simple_nix_str(&string)
                {
                    cfg.principal_overrides.entry((*principal).to_owned()).or_default().mapped_uid =
                        Some(mapped);
                } else {
                    return Err(CompileError::InvalidMappedUid(format!(
                        "principalOverrides.{principal}.mappedUid must be a decimal string"
                    )));
                }
            }
            ["mesh", "rbac", "principalOverrides", principal, "projectedGroups"] => {
                cfg.principal_overrides
                    .entry((*principal).to_owned())
                    .or_default()
                    .projected_groups = Some(extract_string_list(&value)?);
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
            ["groups"] => role.groups = extract_string_list(&value)?,
            ["groups64"] => {
                return Err(CompileError::RemovedField("roles.*.groups64".to_owned()));
            }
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
                        "posix" | "posixGroupSet" => ScopeMode::PosixGroupSet,
                        "explicit" => ScopeMode::ExplicitAcl,
                        "intersect" => ScopeMode::IntersectPosix9P,
                        other => return Err(CompileError::InvalidScopeMode(other.to_owned())),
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
            ["mappedUid"] => {
                if let ast::Expr::Str(string) = value
                    && let Some(mapped) = decode_simple_nix_str(&string)
                {
                    overrides.mapped_uid = Some(mapped);
                } else {
                    return Err(CompileError::InvalidMappedUid(
                        "mappedUid must be a decimal string".to_owned(),
                    ));
                }
            }
            ["projectedGroups"] => {
                overrides.projected_groups = Some(extract_string_list(&value)?);
            }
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
    let mut cfg = ParsedRbacConfig {
        anonymous_enable: true,
        anon_perm_ceiling: PermMask::EMPTY,
        anon_acls: BTreeMap::new(),
        local_group_ceiling: Vec::new(),
        local_group_claims: Vec::new(),
        roles: BTreeMap::new(),
        providers: BTreeMap::new(),
        memberships: BTreeMap::new(),
        principal_overrides: BTreeMap::new(),
        quota_profiles: BTreeMap::new(),
        scope_quotas: BTreeMap::new(),
        policy_seq: None,
    };
    for entry in provider_set.attrpath_values() {
        let Some(key) = single_key(&entry) else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        if key == "slot" {
            let raw = extract_u64(&value, "slot")?;
            let slot = u16::try_from(raw).map_err(|_| CompileError::InvalidHexValue {
                field: "slot".to_owned(),
                value: raw.to_string(),
            })?;
            if slot == 0 {
                return Err(CompileError::ProviderSlotZeroReserved(provider_domain.to_owned()));
            }
            cfg.providers.entry(provider_domain.to_owned()).or_insert_with(|| {
                empty_provider(provider_domain)
            }).slot = slot;
            continue;
        }
        apply_provider_field(&mut cfg, provider_domain, &key, &value)?;
    }
    Ok(cfg
        .providers
        .remove(provider_domain)
        .unwrap_or_else(|| empty_provider(provider_domain)))
}

fn parse_group_claims(claim_set: &ast::AttrSet) -> Result<Vec<GroupClaimSpec>, CompileError> {
    let mut out = Vec::new();
    for item in claim_set.attrpath_values() {
        if let (Some(gid), Some(value)) = (single_key(&item), item.value()) {
            parse_claim_value(&gid, &value, &mut out)?;
        }
    }
    Ok(out)
}

fn parse_claim_value(
    gid: &str,
    value: &ast::Expr,
    out: &mut Vec<GroupClaimSpec>,
) -> Result<(), CompileError> {
    match value {
        ast::Expr::AttrSet(set) => out.push(parse_single_claim(gid, set)?),
        ast::Expr::List(list) => {
            for item in list.items() {
                let ast::Expr::AttrSet(set) = item else {
                    return Err(CompileError::InvalidGroupClaim(format!(
                        "groupClaims.{gid} list entries must be attrsets"
                    )));
                };
                out.push(parse_single_claim(gid, &set)?);
            }
        }
        _ => {
            return Err(CompileError::InvalidGroupClaim(format!(
                "groupClaims.{gid} must be an attrset or list of attrsets"
            )));
        }
    }
    Ok(())
}

fn parse_single_claim(
    gid: &str,
    set: &ast::AttrSet,
) -> Result<GroupClaimSpec, CompileError> {
    let mut role = None;
    let mut required = None;
    for entry in set.attrpath_values() {
        let Some(key) = single_key(&entry) else {
            continue;
        };
        let Some(value) = entry.value() else {
            continue;
        };
        match key.as_str() {
            "role" => {
                if let ast::Expr::Str(string) = value
                    && let Some(text) = decode_simple_nix_str(&string)
                {
                    role = Some(text);
                } else {
                    return Err(CompileError::InvalidGroupClaim(format!(
                        "groupClaims.{gid}.role must be a string"
                    )));
                }
            }
            "required" => required = Some(extract_string_list(&value)?),
            other => {
                return Err(CompileError::InvalidGroupClaim(format!(
                    "groupClaims.{gid}.{other} is not a claim field"
                )));
            }
        }
    }
    let role = role.ok_or_else(|| {
        CompileError::InvalidGroupClaim(format!("groupClaims.{gid}.role is required"))
    })?;
    Ok(GroupClaimSpec {
        gid: gid.to_owned(),
        role,
        required: required.unwrap_or_default(),
    })
}

fn parse_projections(value: &ast::Expr) -> Result<Vec<(String, String)>, CompileError> {
    let mut out = Vec::new();
    match value {
        ast::Expr::AttrSet(set) => {
            for item in set.attrpath_values() {
                let (Some(origin), Some(value)) = (single_key(&item), item.value()) else {
                    continue;
                };
                let ast::Expr::Str(string) = value else {
                    return Err(CompileError::InvalidProjection(format!(
                        "projections.{origin} must name a serving group token"
                    )));
                };
                let Some(serving) = decode_simple_nix_str(&string) else {
                    return Err(CompileError::InvalidProjection(format!(
                        "projections.{origin} is interpolated"
                    )));
                };
                out.push((origin, serving));
            }
        }
        ast::Expr::List(list) => {
            for item in list.items() {
                let ast::Expr::AttrSet(set) = item else {
                    return Err(CompileError::InvalidProjection(
                        "projection entries must be attrsets".to_owned(),
                    ));
                };
                let mut origin = None;
                let mut serving = None;
                for entry in set.attrpath_values() {
                    let (Some(key), Some(value)) = (single_key(&entry), entry.value()) else {
                        continue;
                    };
                    match key.as_str() {
                        "origin" => {
                            if let ast::Expr::Str(string) = value {
                                origin = decode_simple_nix_str(&string);
                            }
                        }
                        "serving" => {
                            if let ast::Expr::Str(string) = value {
                                serving = decode_simple_nix_str(&string);
                            }
                        }
                        _ => {}
                    }
                }
                let (Some(origin), Some(serving)) = (origin, serving) else {
                    return Err(CompileError::InvalidProjection(
                        "projection requires origin and serving".to_owned(),
                    ));
                };
                out.push((origin, serving));
            }
        }
        _ => {
            return Err(CompileError::InvalidProjection(
                "projections must be an attrset or list".to_owned(),
            ));
        }
    }
    Ok(out)
}

fn parse_uid_mappings(
    value: &ast::Expr,
    provider_domain: &str,
) -> Result<BTreeMap<String, String>, CompileError> {
    let ast::Expr::AttrSet(set) = value else {
        return Err(CompileError::InvalidMappedUid(format!(
            "roadsProviders.{provider_domain}.mappings must be an attrset"
        )));
    };
    let mut out = BTreeMap::new();
    for item in set.attrpath_values() {
        let (Some(origin), Some(value)) = (single_key(&item), item.value()) else {
            continue;
        };
        let ast::Expr::Str(string) = value else {
            return Err(CompileError::InvalidMappedUid(format!(
                "roadsProviders.{provider_domain}.mappings.{origin} must be a decimal string"
            )));
        };
        let Some(mapped) = decode_simple_nix_str(&string) else {
            return Err(CompileError::InvalidMappedUid(format!(
                "roadsProviders.{provider_domain}.mappings.{origin} is interpolated"
            )));
        };
        out.insert(origin, mapped);
    }
    Ok(out)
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

fn parse_canonical_u64(raw: &str) -> Result<u64, ()> {
    if raw.is_empty()
        || raw.len() > 20
        || (raw.len() > 1 && raw.starts_with('0'))
        || !raw.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(());
    }
    raw.parse::<u64>().map_err(|_| ())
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
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use crypto::identity::directory::VerifiedDirectory;
    use crypto::identity::directory;
    use crypto::identity::{
        AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid,
    };

    const SAMPLE: &str = r#"
    # header
    { config, lib, ... }:
    {
      networking.domain = "acme.r9";
      mesh.rbac = {
        roles = {
          eng_base = {
            groups = [ "archive" "dev" ];
            acls."/n/fossil/docs" = { grant = [ "walk" "read" "stat" ]; };
          };
          silicon_eng = {
            includes = [ "eng_base" ];
            groups = [ "jv_tapeout" "gpu_infer" ];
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
          groupCeiling = [ "jv_tapeout" "gpu_infer" "archive" ];
          allowedPermCeiling = [ "walk" "read" "write" "create" "stat" "exec" "stream" ];
          mappings = { "4011" = "4011"; };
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

    const USERS: &[u8] = b"1001:larry::\n4011:foundry::\ng64:archive::\ng65:dev::\ng66:jv_tapeout::\ng67:gpu_infer::\n";

    fn directory_for<'a>(seed: &[u8; 32], body: &'a [u8]) -> VerifiedDirectory<'a> {
        let pin = RootPin {
            domain: Domain::from_name("acme.r9"),
            key: AuthorityKey {
                issuer_id: IssuerId::new([0x42; 16]).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
            },
        };
        let sig = directory::sign(&pin, 1, body, seed).unwrap();
        VerifiedDirectory::verify(&sig, body, &pin, 1).unwrap()
    }

    #[test]
    fn extracts_domain_and_compiles_stacked_policy() {
        assert_eq!(extract_domain_name(SAMPLE).as_deref(), Some("acme.r9"));
        let seed = [0x42; 32];
        let dir = directory_for(&seed, USERS);
        let ir = compile_nix_to_ir_with_directory("acme.r9", SAMPLE, None, Some(&dir))
            .expect("compile");
        assert_eq!(ir.role_names.len(), 3);
        assert_eq!(ir.providers.len(), 2);
        assert_eq!(ir.scopes[0].canon_path, "/");

        let larry = ir
            .principals
            .iter()
            .find(|principal| principal.provider_slot == 0 && principal.uid == Uid::new(1001).unwrap())
            .unwrap();
        let jv = ir.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
        let perm = eval_ir_principal_perm(&ir, larry, jv.scope_id);
        assert!(perm.contains(PermMask::READ));
        assert!(!perm.contains(PermMask::WRITE));
        assert!(larry.projected_groups.contains(66));
        assert!(larry.projected_groups.contains(67));

        let fed = ir.principals.iter().find(|principal| principal.provider_slot == 1).unwrap();
        assert_eq!(fed.uid, Uid::new(4011).unwrap());
        assert_eq!(fed.mapped_uid, Uid::new(4011).unwrap());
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
        let public = scope_id(&ir, "/n/fossil/public");
        let perm = eval_ir_anonymous(&ir, public);
        assert!(perm.contains(PermMask::READ));
        assert!(!perm.contains(PermMask::WRITE));
        assert!(ir.anon_role.is_some());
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
            beta  = { includes = [ "alpha" ]; };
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
              mappings = { "1" = "1"; };
            };
            memberships = {
              reader = [ "local:1001" ];
            };
        }; }
        "#;
        let seed = [0x42; 32];
        let dir = directory_for(&seed, USERS);
        let ir1 = compile_nix_to_ir_with_directory("acme.r9", v1, None, Some(&dir)).unwrap();
        let tables = ir1.policy_tables();
        let sig = directory::sign(dir.root(), 1, USERS, &seed).unwrap();
        let image = r9_rbac::encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables,
            &dir,
            &r9_rbac::SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 1,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        let policy = r9_rbac::decode_and_verify(
            &DalekEd25519,
            &image,
            &ir1.domain_hash,
            1,
            1,
            dir.root(),
            &dir,
        )
        .unwrap();
        let _ = sig;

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
              mappings = { "1" = "1"; };
            };
            memberships = {
              reader = [ "local:1001" ];
              hold = [ "local:1001" ];
            };
        }; }
        "#;
        let ir2 = compile_nix_to_ir_with_directory("acme.r9", v2, Some(&policy), Some(&dir)).unwrap();
        let pub_epoch = ir2.scopes.iter().find(|s| s.canon_path == "/pub").unwrap().stateless_epoch;
        let anon_epoch =
            ir2.scopes.iter().find(|s| s.canon_path == "/anon").unwrap().stateless_epoch;
        assert_eq!(pub_epoch, 2, "cross-role guardrailDeny + provider disable must bump epoch");
        assert_eq!(anon_epoch, 2, "disabling anonymous tier-0 read must bump epoch");
    }
}
