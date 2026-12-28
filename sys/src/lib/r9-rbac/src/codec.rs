//! Canonical `R9RBAC\0\0` encoder and decoder.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::ToString;
use alloc::vec::Vec;

use crypto::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{Gid, IssuerId, RootPin, Uid};
use crypto::mac::Blake3;
use ds::idset64::{self, IdSet64, Limits};

use crate::quota::{
    QuotaBinding, QuotaBindingKind, QuotaError, QuotaPolicy, QuotaProfile,
};
use crate::wire::{
    self, ANON_FLAG_HAS_ROLE, CLAIM_REC_LEN, DIRECTORY_MAGIC, DIRECTORY_PREFIX_LEN,
    GROUP_LIMITS, HEADER_LEN, LABEL_MAX_LEN, LABEL_MIN_LEN, MAX_ARENA_BYTES, MAX_IMAGE_BYTES,
    MAX_ROLE_ID, MAX_SCOPES, PRIN_FLAG_HAS_DROP_ROLES, PRIN_FLAG_HAS_EXPLICIT_ROLES,
    PRINCIPAL_REC_LEN, PROJECTION_REC_LEN, PROVIDER_REC_LEN, QUOTA_BINDING_REC_LEN,
    QUOTA_PROFILE_REC_LEN, RULE_REC_LEN, SCOPE_REC_LEN, USER_OVERRIDE_REC_LEN,
};
use crate::{
    ClaimRecord, DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PolicyTables,
    PrincipalRecord, ProjectionRecord, ProviderRecord, RbacError, ScopeMode, ScopeRecord,
    ScopeRuleEntry, SerializeError, SigningParams, UserScopeOverride,
};

pub fn body_digest(body: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(wire::BODY_LABEL);
    hasher.update(body);
    hasher.finalize()
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct LimitsConfig {
    pub image_bytes: usize,
    pub referenced_bytes: usize,
    pub sets: Limits,
}

impl LimitsConfig {
    pub(crate) const fn canonical() -> Self {
        Self {
            image_bytes: MAX_IMAGE_BYTES,
            referenced_bytes: wire::MAX_REFERENCED_BYTES,
            sets: wire::CUMULATIVE_SET_LIMITS,
        }
    }

    pub(crate) fn with_policy_limits(limits: crate::membership::PolicyLimits) -> Self {
        let clamp = |a: usize, b: usize| a.min(b);
        Self {
            image_bytes: clamp(limits.image_bytes, MAX_IMAGE_BYTES),
            referenced_bytes: clamp(limits.referenced_bytes, wire::MAX_REFERENCED_BYTES),
            sets: Limits {
                bytes: clamp(limits.sets.bytes, wire::CUMULATIVE_SET_LIMITS.bytes),
                buckets: clamp(limits.sets.buckets, wire::CUMULATIVE_SET_LIMITS.buckets),
                containers: clamp(limits.sets.containers, wire::CUMULATIVE_SET_LIMITS.containers),
                members: clamp(
                    usize::try_from(limits.sets.members).unwrap_or(usize::MAX),
                    usize::try_from(wire::CUMULATIVE_SET_LIMITS.members).unwrap_or(usize::MAX),
                ) as u64,
                charge: clamp(limits.sets.charge, wire::CUMULATIVE_SET_LIMITS.charge),
            },
        }
    }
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

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn table<T>(len: usize) -> Result<Vec<T>, RbacError> {
    let mut rows = Vec::new();
    rows.try_reserve_exact(len).map_err(|_| RbacError::Allocation)?;
    Ok(rows)
}

struct Arena<'a> {
    bytes: &'a [u8],
    prefix: usize,
    referenced_remaining: usize,
    sets_remaining: Limits,
}

impl<'a> Arena<'a> {
    fn slice(&mut self, offset: u32, len: usize) -> Result<&'a [u8], RbacError> {
        let start = usize::try_from(offset).map_err(|_| RbacError::SectionOutOfBounds)?;
        let end = start.checked_add(len).ok_or(RbacError::SectionOutOfBounds)?;
        if start < self.prefix {
            return Err(RbacError::InvalidRecord);
        }
        if len > self.referenced_remaining {
            return Err(RbacError::Limit);
        }
        let bytes = self.bytes.get(start..end).ok_or(RbacError::SectionOutOfBounds)?;
        self.referenced_remaining -= len;
        Ok(bytes)
    }

    fn set(&mut self, reference: wire::SetRef) -> Result<IdSet64, RbacError> {
        if reference.is_empty_length() {
            return Err(RbacError::InvalidRecord);
        }
        let len = usize::try_from(reference.length).map_err(|_| RbacError::SectionOutOfBounds)?;
        let frame = self.slice(reference.offset, len)?;
        let mut per_set = GROUP_LIMITS;
        let set = IdSet64::decode_charged(frame, &mut per_set).map_err(RbacError::Set)?;
        let used = Limits {
            bytes: GROUP_LIMITS.bytes - per_set.bytes,
            buckets: GROUP_LIMITS.buckets - per_set.buckets,
            containers: GROUP_LIMITS.containers - per_set.containers,
            members: GROUP_LIMITS.members - per_set.members,
            charge: GROUP_LIMITS.charge - per_set.charge,
        };
        self.sets_remaining.bytes = self
            .sets_remaining
            .bytes
            .checked_sub(used.bytes)
            .ok_or(RbacError::Set(idset64::Error::Limit))?;
        self.sets_remaining.buckets = self
            .sets_remaining
            .buckets
            .checked_sub(used.buckets)
            .ok_or(RbacError::Set(idset64::Error::Limit))?;
        self.sets_remaining.containers = self
            .sets_remaining
            .containers
            .checked_sub(used.containers)
            .ok_or(RbacError::Set(idset64::Error::Limit))?;
        self.sets_remaining.members = self
            .sets_remaining
            .members
            .checked_sub(used.members)
            .ok_or(RbacError::Set(idset64::Error::Limit))?;
        self.sets_remaining.charge = self
            .sets_remaining
            .charge
            .checked_sub(used.charge)
            .ok_or(RbacError::Set(idset64::Error::Limit))?;
        Ok(set)
    }
}

fn read_label(input: &mut &[u8]) -> Result<alloc::string::String, RbacError> {
    let Some((&len, rest)) = input.split_first() else {
        return Err(RbacError::InvalidDirectory);
    };
    let len = usize::from(len);
    if !(LABEL_MIN_LEN..=LABEL_MAX_LEN).contains(&len) {
        return Err(RbacError::InvalidDirectory);
    }
    let (text, rest) = rest.split_at_checked(len).ok_or(RbacError::InvalidDirectory)?;
    let text = core::str::from_utf8(text).map_err(|_| RbacError::InvalidDirectory)?;
    if !crypto::identity::valid_name(text) {
        return Err(RbacError::InvalidDirectory);
    }
    *input = rest;
    Ok(text.to_string())
}

fn parse_directory_block(
    arena: &[u8],
    principal_count: u32,
    directory: &VerifiedDirectory<'_>,
) -> Result<DirectoryLabels, RbacError> {
    if arena.len() < DIRECTORY_PREFIX_LEN {
        return Err(RbacError::InvalidDirectory);
    }
    let prefix = &arena[..DIRECTORY_PREFIX_LEN];
    if &prefix[..8] != DIRECTORY_MAGIC {
        return Err(RbacError::InvalidDirectory);
    }
    let group_count = le32(&prefix[8..12]);
    let user_count = le32(&prefix[12..16]);
    if user_count != principal_count
        || group_count != u32::try_from(directory.groups().len()).map_err(|_| RbacError::Limit)?
    {
        return Err(RbacError::InvalidDirectory);
    }
    let sequence = le64(&prefix[16..24]);
    if sequence == 0 || sequence != directory.sequence() {
        return Err(RbacError::InvalidDirectory);
    }
    if &prefix[24..56] != directory.digest() {
        return Err(RbacError::InvalidDirectory);
    }
    let user_n = usize::try_from(user_count).map_err(|_| RbacError::Limit)?;
    let group_n = directory.groups().len();
    let minimum = user_n
        .checked_mul(2)
        .and_then(|n| group_n.checked_mul(10).and_then(|g| n.checked_add(g)))
        .and_then(|n| n.checked_add(DIRECTORY_PREFIX_LEN))
        .ok_or(RbacError::InvalidDirectory)?;
    if minimum > arena.len() {
        return Err(RbacError::InvalidDirectory);
    }
    let mut input = &arena[DIRECTORY_PREFIX_LEN..];
    let mut user_labels = table::<alloc::string::String>(user_n)?;
    for _ in 0..user_n {
        user_labels.push(read_label(&mut input)?);
    }
    let mut group_labels = table::<(Gid, alloc::string::String)>(group_n)?;
    for &(expected_gid, expected_name) in directory.groups() {
        let (gid_bytes, rest) = input.split_at_checked(8).ok_or(RbacError::InvalidDirectory)?;
        let gid = Gid(le64(gid_bytes));
        input = rest;
        let name = read_label(&mut input)?;
        if gid != expected_gid || name != expected_name {
            return Err(RbacError::InvalidDirectory);
        }
        group_labels.push((gid, name));
    }
    let block_len = arena.len() - input.len();
    Ok(DirectoryLabels { sequence, digest: *directory.digest(), user_labels, group_labels, block_len })
}

pub(crate) fn decode_with_limits<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    current_epoch: Option<u16>,
    pin: &RootPin,
    directory: &VerifiedDirectory<'_>,
    limits: LimitsConfig,
) -> Result<DecodedPolicy, RbacError> {
    decode_canonical(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        current_epoch,
        pin,
        directory,
        limits,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_canonical<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    current_epoch: Option<u16>,
    pin: &RootPin,
    directory: &VerifiedDirectory<'_>,
    limits: LimitsConfig,
    verify_signature: bool,
) -> Result<DecodedPolicy, RbacError> {
    if raw.len() < HEADER_LEN {
        return Err(RbacError::TruncatedHeader);
    }
    if raw.len() > MAX_IMAGE_BYTES || raw.len() > limits.image_bytes {
        return Err(RbacError::Limit);
    }
    let h = &raw[..HEADER_LEN];
    if &h[0..8] != wire::MAGIC || h[8..10] != [0, 0] {
        return Err(RbacError::BadMagicOrVersion);
    }
    let issuer_kid = le16(&h[10..12]);
    if issuer_kid == 0 {
        return Err(RbacError::InvalidRecord);
    }
    let flags = le32(&h[12..16]);
    if flags != 0 {
        return Err(RbacError::ReservedBitsSet);
    }
    let policy_seq = le64(&h[16..24]);
    if policy_seq == 0 {
        return Err(RbacError::InvalidRecord);
    }
    if policy_seq < min_accepted_seq {
        return Err(RbacError::StalePolicySequence);
    }
    let issued_epoch = le16(&h[24..26]);
    let min_valid_epoch = le16(&h[26..28]);
    if min_valid_epoch > issued_epoch {
        return Err(RbacError::InvalidRecord);
    }
    if let Some(current) = current_epoch
        && issued_epoch > current
    {
        return Err(RbacError::StalePolicyEpoch);
    }
    let anon_perm_ceiling = PermMask(le16(&h[28..30]));
    if anon_perm_ceiling.has_reserved_bits() {
        return Err(RbacError::ReservedBitsSet);
    }
    let anon_flags = le16(&h[30..32]);
    if anon_flags & !ANON_FLAG_HAS_ROLE != 0 {
        return Err(RbacError::ReservedBitsSet);
    }
    let mut domain_hash = [0u8; 16];
    domain_hash.copy_from_slice(&h[32..48]);
    if &domain_hash != expected_domain_hash || domain_hash != pin.domain.0 {
        return Err(RbacError::DomainHashMismatch);
    }
    let provider_count = le32(&h[48..52]);
    let claim_count = le32(&h[52..56]);
    let scope_count = le32(&h[56..60]);
    let rule_count = le32(&h[60..64]);
    let principal_count = le32(&h[64..68]);
    let projection_count = le32(&h[68..72]);
    let quota_profile_count = le32(&h[72..76]);
    let quota_binding_count = le32(&h[76..80]);
    let arena_byte_len = le32(&h[80..84]);
    let anon_role_raw = le16(&h[84..86]);
    let anon_role_id = if anon_flags & ANON_FLAG_HAS_ROLE != 0 {
        if anon_role_raw > MAX_ROLE_ID {
            return Err(RbacError::InvalidRecord);
        }
        Some(anon_role_raw)
    } else {
        if anon_role_raw != 0 {
            return Err(RbacError::InvalidRecord);
        }
        None
    };
    if h[86..88] != [0, 0] || h[104..112] != [0; 8] {
        return Err(RbacError::ReservedBitsSet);
    }
    let issuer_id = IssuerId::new(h[88..104].try_into().unwrap()).map_err(|_| RbacError::InvalidRecord)?;
    if issuer_id != pin.key.issuer_id || issuer_kid != pin.key.kid.get() {
        return Err(RbacError::IssuerMismatch);
    }
    if directory.root() != pin {
        return Err(RbacError::InvalidDirectory);
    }
    let mut body_blake3 = [0u8; 32];
    body_blake3.copy_from_slice(&h[112..144]);
    let mut ed25519_sig = [0u8; 64];
    ed25519_sig.copy_from_slice(&h[144..208]);
    if verify_signature
        && !verifier.verify_strict(
            &pin.key.ed25519_pub,
            wire::SIG_LABEL,
            &raw[..wire::SIGNED_HEADER_LEN],
            &ed25519_sig,
        )
    {
        return Err(RbacError::InvalidSignature);
    }
    if !ct_eq_32(&body_digest(&raw[HEADER_LEN..]), &body_blake3) {
        return Err(RbacError::BodyDigestMismatch);
    }
    if arena_byte_len > MAX_ARENA_BYTES as u32 {
        return Err(RbacError::Limit);
    }
    let layout = wire::section_layout(
        provider_count,
        claim_count,
        scope_count,
        rule_count,
        principal_count,
        projection_count,
        quota_profile_count,
        quota_binding_count,
        arena_byte_len,
    )
    .ok_or(RbacError::SectionOutOfBounds)?;
    if layout.end != raw.len() {
        return Err(RbacError::SectionOutOfBounds);
    }
    let arena_bytes = &raw[layout.arena.clone()];
    let directory_labels = parse_directory_block(arena_bytes, principal_count, directory)?;
    let mut arena = Arena {
        bytes: arena_bytes,
        prefix: directory_labels.block_len,
        referenced_remaining: limits.referenced_bytes,
        sets_remaining: limits.sets,
    };

    let provider_n =
        usize::try_from(provider_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut providers = table::<ProviderRecord>(provider_n)?;
    let mut previous_slot: Option<u16> = None;
    let mut origins: BTreeSet<[u8; 16]> = BTreeSet::new();
    for (index, chunk) in raw[layout.providers.clone()].chunks_exact(PROVIDER_REC_LEN).enumerate() {
        let slot = le16(&chunk[0..2]);
        if previous_slot.is_some_and(|prev| prev >= slot) {
            return Err(RbacError::InvalidRecord);
        }
        previous_slot = Some(slot);
        if (index == 0 && slot != 0) || (index > 0 && slot == 0) {
            return Err(RbacError::InvalidRecord);
        }
        let enabled = chunk[2];
        let crl_fail_closed = chunk[3];
        if enabled > 1 || crl_fail_closed > 1 {
            return Err(RbacError::InvalidRecord);
        }
        if slot == 0 && (enabled != 1 || crl_fail_closed != 1) {
            return Err(RbacError::InvalidRecord);
        }
        if chunk[40..48] != [0; 8] {
            return Err(RbacError::ReservedBitsSet);
        }
        let mut origin = [0u8; 16];
        origin.copy_from_slice(&chunk[4..20]);
        if slot == 0 {
            if origin != domain_hash {
                return Err(RbacError::InvalidRecord);
            }
        } else if origin == domain_hash {
            return Err(RbacError::InvalidRecord);
        }
        if !origins.insert(origin) {
            return Err(RbacError::InvalidRecord);
        }
        let group_ceiling =
            arena.set(wire::SetRef::from_bytes(chunk[20..28].try_into().unwrap()))?;
        let allowed_perm_ceiling = PermMask(le16(&chunk[28..30]));
        if allowed_perm_ceiling.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        let default_roles_count = usize::from(le16(&chunk[30..32]));
        let default_roles_offset = le32(&chunk[32..36]);
        let default_roles = if default_roles_count == 0 {
            if default_roles_offset != 0 {
                return Err(RbacError::InvalidRecord);
            }
            Vec::new()
        } else {
            let len = default_roles_count.checked_mul(2).ok_or(RbacError::SectionOutOfBounds)?;
            let slice = arena.slice(default_roles_offset, len)?;
            let mut roles = table::<u16>(default_roles_count)?;
            let mut prev: Option<u16> = None;
            for role_bytes in slice.chunks_exact(2) {
                let role = le16(role_bytes);
                if role > MAX_ROLE_ID || anon_role_id == Some(role) {
                    return Err(RbacError::InvalidRecord);
                }
                if prev.is_some_and(|p| p >= role) {
                    return Err(RbacError::InvalidRecord);
                }
                prev = Some(role);
                roles.push(role);
            }
            roles
        };
        providers.push(ProviderRecord {
            provider_slot: slot,
            enabled: enabled == 1,
            crl_fail_closed: crl_fail_closed == 1,
            provider_domain_hash: origin,
            group_ceiling,
            allowed_perm_ceiling,
            default_roles,
            max_crl_staleness_sec: le32(&chunk[36..40]),
        });
    }
    if providers.first().is_none_or(|p| p.provider_slot != 0) {
        return Err(RbacError::InvalidRecord);
    }

    let claim_n = usize::try_from(claim_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut claims = table::<ClaimRecord>(claim_n)?;
    let mut prev_claim: Option<(u16, u64, u16)> = None;
    for chunk in raw[layout.claims.clone()].chunks_exact(CLAIM_REC_LEN) {
        let provider_slot = le16(&chunk[0..2]);
        let role_id = le16(&chunk[2..4]);
        if chunk[4..8] != [0; 4] {
            return Err(RbacError::ReservedBitsSet);
        }
        if role_id > MAX_ROLE_ID || anon_role_id == Some(role_id) {
            return Err(RbacError::InvalidRecord);
        }
        if providers.binary_search_by_key(&provider_slot, |p| p.provider_slot).is_err() {
            return Err(RbacError::InvalidRecord);
        }
        let gid = Gid(le64(&chunk[8..16]));
        let required = arena.set(wire::SetRef::from_bytes(chunk[16..24].try_into().unwrap()))?;
        if required.contains(gid.0) {
            return Err(RbacError::InvalidRecord);
        }
        let key = (provider_slot, gid.0, role_id);
        if prev_claim.is_some_and(|prev| prev >= key) {
            return Err(RbacError::InvalidRecord);
        }
        prev_claim = Some(key);
        claims.push(ClaimRecord { provider_slot, role_id, gid, required });
    }

    if scope_count == 0 || scope_count as usize > MAX_SCOPES {
        return Err(RbacError::InvalidRecord);
    }
    let scope_n = usize::try_from(scope_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut scopes = table::<ScopeRecord>(scope_n)?;
    let mut seen_paths: BTreeSet<alloc::string::String> = BTreeSet::new();
    for (index, chunk) in raw[layout.scopes.clone()].chunks_exact(SCOPE_REC_LEN).enumerate() {
        let parent_scope_id = le16(&chunk[8..10]);
        let scope_id = le16(&chunk[10..12]);
        if usize::from(scope_id) != index {
            return Err(RbacError::InvalidRecord);
        }
        if index == 0 {
            if parent_scope_id != 0 {
                return Err(RbacError::InvalidRecord);
            }
        } else if usize::from(parent_scope_id) >= index {
            return Err(RbacError::InvalidRecord);
        }
        let scope_mode = ScopeMode::from_u8(chunk[12]).ok_or(RbacError::ReservedBitsSet)?;
        if chunk[13] != 0 {
            return Err(RbacError::ReservedBitsSet);
        }
        let stateless_epoch = le16(&chunk[14..16]);
        if stateless_epoch == 0 {
            return Err(RbacError::InvalidRecord);
        }
        if chunk[22..24] != [0, 0] {
            return Err(RbacError::ReservedBitsSet);
        }
        let path_offset = le32(&chunk[16..20]);
        let path_len = usize::from(le16(&chunk[20..22]));
        if path_len == 0 {
            return Err(RbacError::InvalidRecord);
        }
        let path_bytes = arena.slice(path_offset, path_len)?;
        if path_bytes.contains(&0) {
            return Err(RbacError::InvalidRecord);
        }
        let canon_path = core::str::from_utf8(path_bytes)
            .map_err(|_| RbacError::InvalidRecord)?
            .to_string();
        if canon_path.is_empty() || canon_path != crate::normalize_scope_path(&canon_path) {
            return Err(RbacError::InvalidRecord);
        }
        if index == 0 && canon_path != "/" {
            return Err(RbacError::InvalidRecord);
        }
        if !seen_paths.insert(canon_path.clone()) {
            return Err(RbacError::Collision);
        }
        let path_hash64 = le64(&chunk[0..8]);
        if path_hash64 != wire::scope_path_hash64(&domain_hash, &canon_path) {
            return Err(RbacError::InvalidRecord);
        }
        scopes.push(ScopeRecord {
            scope_id,
            parent_scope_id,
            canon_path,
            path_hash64,
            scope_mode,
            stateless_epoch,
            flags: chunk[13],
        });
    }

    let rule_n = usize::try_from(rule_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut scope_role_rules = table::<ScopeRuleEntry>(rule_n)?;
    let mut prev_rule: Option<(u16, u16)> = None;
    for chunk in raw[layout.rules.clone()].chunks_exact(RULE_REC_LEN) {
        let scope_id = le16(&chunk[0..2]);
        let role_id = le16(&chunk[2..4]);
        if usize::from(scope_id) >= scope_n || role_id > MAX_ROLE_ID {
            return Err(RbacError::InvalidRecord);
        }
        let allow = PermMask(le16(&chunk[4..6]));
        let guard_deny = PermMask(le16(&chunk[6..8]));
        if allow.has_reserved_bits() || guard_deny.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        let key = (scope_id, role_id);
        if prev_rule.is_some_and(|prev| prev >= key) {
            return Err(RbacError::InvalidRecord);
        }
        prev_rule = Some(key);
        scope_role_rules.push(ScopeRuleEntry { scope_id, role_id, allow, guard_deny });
    }

    let principal_n =
        usize::try_from(principal_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut principals = table::<PrincipalRecord>(principal_n)?;
    let mut prev_principal: Option<(u16, u64)> = None;
    let mut mapped_uids: BTreeSet<u64> = BTreeSet::new();
    let mut slot0_uids: BTreeSet<u64> = BTreeSet::new();
    for chunk in raw[layout.principals.clone()].chunks_exact(PRINCIPAL_REC_LEN) {
        let provider_slot = le16(&chunk[0..2]);
        if providers.binary_search_by_key(&provider_slot, |p| p.provider_slot).is_err() {
            return Err(RbacError::InvalidRecord);
        }
        let flags = le16(&chunk[2..4]);
        if flags & !(PRIN_FLAG_HAS_EXPLICIT_ROLES | PRIN_FLAG_HAS_DROP_ROLES) != 0 {
            return Err(RbacError::ReservedBitsSet);
        }
        let uid = Uid::new(le64(&chunk[4..12])).map_err(|_| RbacError::InvalidRecord)?;
        let mapped_uid = Uid::new(le64(&chunk[12..20])).map_err(|_| RbacError::InvalidRecord)?;
        if provider_slot == 0 && mapped_uid != uid {
            return Err(RbacError::InvalidRecord);
        }
        let key = (provider_slot, uid.get());
        if prev_principal.is_some_and(|prev| prev >= key) {
            return Err(RbacError::InvalidRecord);
        }
        prev_principal = Some(key);
        if !mapped_uids.insert(mapped_uid.get()) {
            return Err(RbacError::Collision);
        }
        if provider_slot == 0 {
            slot0_uids.insert(uid.get());
        }
        let projected_groups =
            arena.set(wire::SetRef::from_bytes(chunk[20..28].try_into().unwrap()))?;
        let roles_offset = le32(&chunk[28..32]);
        let role_count = le32(&chunk[32..36]);
        let override_count = le32(&chunk[36..40]);
        if role_count > 65535 {
            return Err(RbacError::InvalidRecord);
        }
        if override_count > scope_count {
            return Err(RbacError::InvalidRecord);
        }
        let has_explicit = flags & PRIN_FLAG_HAS_EXPLICIT_ROLES != 0;
        if has_explicit != (role_count != 0) {
            return Err(RbacError::InvalidRecord);
        }
        let roles_len =
            usize::try_from(role_count).map_err(|_| RbacError::SectionOutOfBounds)?.checked_mul(2).ok_or(RbacError::SectionOutOfBounds)?;
        let overrides_len =
            usize::try_from(override_count).map_err(|_| RbacError::SectionOutOfBounds)?.checked_mul(USER_OVERRIDE_REC_LEN).ok_or(RbacError::SectionOutOfBounds)?;
        let slice_len = roles_len.checked_add(overrides_len).ok_or(RbacError::SectionOutOfBounds)?;
        let mut active_roles = Vec::new();
        let mut overrides = Vec::new();
        if slice_len == 0 {
            if roles_offset != 0 {
                return Err(RbacError::InvalidRecord);
            }
        } else {
            let slice = arena.slice(roles_offset, slice_len)?;
            active_roles
                .try_reserve_exact(role_count as usize)
                .map_err(|_| RbacError::Allocation)?;
            let (role_bytes, override_bytes) = slice.split_at(roles_len);
            let mut prev_role: Option<u16> = None;
            for role_bytes in role_bytes.chunks_exact(2) {
                let role = le16(role_bytes);
                if role > MAX_ROLE_ID || anon_role_id == Some(role) {
                    return Err(RbacError::InvalidRecord);
                }
                if prev_role.is_some_and(|prev| prev >= role) {
                    return Err(RbacError::InvalidRecord);
                }
                prev_role = Some(role);
                active_roles.push(role);
            }
            overrides
                .try_reserve_exact(override_count as usize)
                .map_err(|_| RbacError::Allocation)?;
            let mut prev_scope: Option<u16> = None;
            for row in override_bytes.chunks_exact(USER_OVERRIDE_REC_LEN) {
                let scope_id = le16(&row[0..2]);
                if usize::from(scope_id) >= scope_n {
                    return Err(RbacError::InvalidRecord);
                }
                if prev_scope.is_some_and(|prev| prev >= scope_id) {
                    return Err(RbacError::InvalidRecord);
                }
                prev_scope = Some(scope_id);
                if row[6..8] != [0, 0] {
                    return Err(RbacError::ReservedBitsSet);
                }
                let allow = PermMask(le16(&row[2..4]));
                let deny = PermMask(le16(&row[4..6]));
                if allow.has_reserved_bits() || deny.has_reserved_bits() {
                    return Err(RbacError::ReservedBitsSet);
                }
                overrides.push(UserScopeOverride { scope_id, allow, deny });
            }
        }
        principals.push(PrincipalRecord {
            provider_slot,
            flags,
            uid,
            mapped_uid,
            projected_groups,
            active_roles,
            overrides,
        });
    }
    for principal in &principals {
        if principal.provider_slot != 0 && slot0_uids.contains(&principal.mapped_uid.get()) {
            return Err(RbacError::Collision);
        }
    }
    if principals.len() != directory_labels.user_labels.len() {
        return Err(RbacError::InvalidDirectory);
    }
    for (principal, label) in principals.iter().zip(&directory_labels.user_labels) {
        if directory.user_name(principal.mapped_uid) != Some(label.as_str()) {
            return Err(RbacError::InvalidDirectory);
        }
    }

    if !(crate::wire::MIN_QUOTA_PROFILES..=crate::wire::MAX_QUOTA_PROFILES)
        .contains(&(quota_profile_count as usize))
    {
        return Err(RbacError::InvalidQuotaRecord);
    }
    let profile_n =
        usize::try_from(quota_profile_count).map_err(|_| RbacError::InvalidQuotaRecord)?;
    let mut profiles = table::<QuotaProfile>(profile_n)?;
    for chunk in raw[layout.quota_profiles.clone()].chunks_exact(QUOTA_PROFILE_REC_LEN) {
        profiles.push(QuotaProfile::decode_le(chunk).map_err(|_| RbacError::InvalidQuotaRecord)?);
    }
    let binding_n =
        usize::try_from(quota_binding_count).map_err(|_| RbacError::InvalidQuotaRecord)?;
    let mut bindings = table::<QuotaBinding>(binding_n)?;
    for chunk in raw[layout.quota_bindings.clone()].chunks_exact(QUOTA_BINDING_REC_LEN) {
        bindings.push(QuotaBinding::decode_le(chunk).map_err(|_| RbacError::InvalidQuotaRecord)?);
    }
    let quota = QuotaPolicy { profiles, bindings };
    quota.validate().map_err(|_| RbacError::InvalidQuotaRecord)?;
    validate_bindings_context(&quota.bindings, &providers, scopes.len(), &principals, anon_role_id)
        .map_err(|_| RbacError::InvalidQuotaRecord)?;

    let projection_n =
        usize::try_from(projection_count).map_err(|_| RbacError::SectionOutOfBounds)?;
    let mut projections = table::<ProjectionRecord>(projection_n)?;
    let mut prev_projection: Option<(u16, u64)> = None;
    for chunk in raw[layout.projections.clone()].chunks_exact(PROJECTION_REC_LEN) {
        let provider_slot = le16(&chunk[0..2]);
        if provider_slot == 0
            || providers.binary_search_by_key(&provider_slot, |p| p.provider_slot).is_err()
        {
            return Err(RbacError::InvalidRecord);
        }
        let origin_gid = Gid(le64(&chunk[2..10]));
        let serving_gid = Gid(le64(&chunk[10..18]));
        let key = (provider_slot, origin_gid.0);
        if prev_projection.is_some_and(|prev| prev >= key) {
            return Err(RbacError::InvalidRecord);
        }
        prev_projection = Some(key);
        projections.push(ProjectionRecord { provider_slot, origin_gid, serving_gid });
    }

    Ok(DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid,
            flags,
            policy_seq,
            issued_epoch,
            min_valid_epoch,
            anon_perm_ceiling,
            anon_flags,
            anon_role_id,
            domain_hash,
            provider_count,
            claim_count,
            scope_count,
            rule_count,
            principal_count,
            projection_count,
            quota_profile_count,
            quota_binding_count,
            arena_byte_len,
            issuer_id,
            body_blake3,
            ed25519_sig,
        },
        providers,
        claims,
        scopes,
        scope_role_rules,
        principals,
        projections,
        quota,
        directory: directory_labels,
    })
}

fn validate_bindings_context(
    bindings: &[QuotaBinding],
    providers: &[ProviderRecord],
    scope_count: usize,
    principals: &[PrincipalRecord],
    anon_role: Option<u16>,
) -> Result<(), QuotaError> {
    let provider_exists =
        |slot: u16| providers.binary_search_by_key(&slot, |p| p.provider_slot).is_ok();
    let scope_exists = |id: u16| usize::from(id) < scope_count;
    let valid_role = |role: u16| role <= MAX_ROLE_ID && anon_role != Some(role);
    for binding in bindings {
        match binding.kind {
            QuotaBindingKind::RoleDefault => {
                if !valid_role(binding.role_id) {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::ProviderCeiling => {
                if !provider_exists(binding.provider_slot) {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::ScopeGuardrail | QuotaBindingKind::ScopeDefault => {
                if !binding.scope_present || !scope_exists(binding.scope_id) {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::RoleScopeQuota => {
                if !binding.scope_present
                    || !scope_exists(binding.scope_id)
                    || !valid_role(binding.role_id)
                {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::PrincipalOverride => {
                if !provider_exists(binding.provider_slot)
                    || !principals.iter().any(|p| {
                        p.provider_slot == binding.provider_slot
                            && p.uid.get() == binding.principal_uid
                    })
                    || (binding.scope_present && !scope_exists(binding.scope_id))
                {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
        }
    }
    Ok(())
}

/// Decode and cryptographically verify one canonical `R9RBAC\0\0` policy image.
///
/// The caller supplies the independently pinned serving root and a verified
/// serving directory; policy header domain/issuer/KID, directory labels, body
/// digest, signature, and full-width sequence/epoch floors are all checked.
#[allow(clippy::too_many_arguments)]
pub fn decode_and_verify<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    current_epoch: u16,
    pin: &RootPin,
    directory: &VerifiedDirectory<'_>,
) -> Result<DecodedPolicy, RbacError> {
    decode_canonical(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        Some(current_epoch),
        pin,
        directory,
        LimitsConfig::canonical(),
        true,
    )
}

fn encode_set_frame(groups: &IdSet64) -> Result<Vec<u8>, SerializeError> {
    let len = groups.encoded_len().map_err(|_| SerializeError::InvalidRecord)?;
    if len > GROUP_LIMITS.bytes || groups.len() > u128::from(GROUP_LIMITS.members) {
        return Err(SerializeError::Limit);
    }
    let mut frame = Vec::new();
    frame.try_reserve_exact(len).map_err(|_| SerializeError::Allocation)?;
    frame.resize(len, 0);
    groups.encode_into(&mut frame).map_err(|_| SerializeError::InvalidRecord)?;
    IdSet64::decode_exact(&frame, GROUP_LIMITS).map_err(|e| match e {
        idset64::Error::Limit => SerializeError::Limit,
        _ => SerializeError::InvalidRecord,
    })?;
    Ok(frame)
}

fn append_bytes(arena: &mut Vec<u8>, bytes: &[u8]) -> Result<(), SerializeError> {
    let new_len = arena.len().checked_add(bytes.len()).ok_or(SerializeError::Limit)?;
    if new_len > MAX_ARENA_BYTES {
        return Err(SerializeError::Limit);
    }
    arena.try_reserve(bytes.len()).map_err(|_| SerializeError::Allocation)?;
    arena.extend_from_slice(bytes);
    Ok(())
}

fn append_set(
    arena: &mut Vec<u8>,
    groups: &IdSet64,
    dedup: &mut BTreeMap<Vec<u8>, wire::SetRef>,
) -> Result<wire::SetRef, SerializeError> {
    let frame = encode_set_frame(groups)?;
    if let Some(reference) = dedup.get(&frame) {
        return Ok(*reference);
    }
    let offset = u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
    let length = u32::try_from(frame.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
    append_bytes(arena, &frame)?;
    let reference = wire::SetRef { offset, length };
    dedup.insert(frame, reference);
    Ok(reference)
}

fn valid_role(role: u16, anon_role: Option<u16>) -> bool {
    role <= MAX_ROLE_ID && anon_role != Some(role)
}

fn sorted_unique_roles(
    roles: &[u16],
    anon_role: Option<u16>,
    table_name: &'static str,
) -> Result<Vec<u16>, SerializeError> {
    let mut sorted = roles.to_vec();
    sorted.sort_unstable();
    if sorted.windows(2).any(|w| w[0] == w[1]) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    for &role in &sorted {
        if !valid_role(role, anon_role) {
            return Err(SerializeError::InvalidRecord);
        }
    }
    let _ = table_name;
    Ok(sorted)
}

/// Deterministically serialize and Ed25519-sign one canonical `R9RBAC\0\0` image.
pub fn encode_signed_policy<S: Ed25519Signer>(
    signer: &S,
    signing_seed: &[u8; 32],
    tables: &PolicyTables,
    directory: &VerifiedDirectory<'_>,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    let pin = directory.root();
    if tables.domain_hash != pin.domain.0 || signer.pubkey_from_seed(signing_seed) != pin.key.ed25519_pub {
        return Err(SerializeError::UntrustedPolicy);
    }
    if params.issuer_kid == 0 || params.issuer_kid != pin.key.kid.get() {
        return Err(SerializeError::UntrustedPolicy);
    }
    if params.flags != 0 {
        return Err(SerializeError::ReservedBitsSet);
    }
    if params.policy_seq == 0 || params.min_valid_epoch > params.issued_epoch {
        return Err(SerializeError::InvalidRecord);
    }
    if tables.anon_perm_ceiling.has_reserved_bits() {
        return Err(SerializeError::ReservedBitsSet);
    }
    let anon_role = tables.anon_role;
    if let Some(role) = anon_role
        && role > MAX_ROLE_ID
    {
        return Err(SerializeError::InvalidRecord);
    }

    let mut providers = tables.providers.clone();
    providers.sort_by_key(|p| p.provider_slot);
    if providers.windows(2).any(|w| w[0].provider_slot == w[1].provider_slot) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    if providers.first().is_none_or(|p| p.provider_slot != 0) {
        return Err(SerializeError::InvalidRecord);
    }
    let mut origins: BTreeSet<[u8; 16]> = BTreeSet::new();
    let mut provider_default_roles: Vec<Vec<u16>> = Vec::new();
    provider_default_roles.try_reserve(providers.len()).map_err(|_| SerializeError::Allocation)?;
    for provider in &mut providers {
        if provider.provider_slot == 0 {
            if !provider.enabled
                || !provider.crl_fail_closed
                || provider.provider_domain_hash != tables.domain_hash
            {
                return Err(SerializeError::InvalidRecord);
            }
        } else if provider.provider_domain_hash == tables.domain_hash {
            return Err(SerializeError::InvalidRecord);
        }
        if !origins.insert(provider.provider_domain_hash) {
            return Err(SerializeError::DuplicateSectionKey);
        }
        if provider.allowed_perm_ceiling.has_reserved_bits() {
            return Err(SerializeError::ReservedBitsSet);
        }
        let roles =
            sorted_unique_roles(&provider.default_roles, anon_role, "provider.default_roles")?;
        if roles.len() > u16::MAX as usize {
            return Err(SerializeError::TableCountOverflow("provider.default_roles"));
        }
        provider.default_roles = roles.clone();
        provider_default_roles.push(roles);
    }

    let mut claims = tables.claims.clone();
    claims.sort_by_key(|c| (c.provider_slot, c.gid.0, c.role_id));
    if claims
        .windows(2)
        .any(|w| (w[0].provider_slot, w[0].gid.0, w[0].role_id) == (w[1].provider_slot, w[1].gid.0, w[1].role_id))
    {
        return Err(SerializeError::DuplicateSectionKey);
    }
    for claim in &claims {
        if !valid_role(claim.role_id, anon_role) {
            return Err(SerializeError::InvalidRecord);
        }
        if providers.binary_search_by_key(&claim.provider_slot, |p| p.provider_slot).is_err() {
            return Err(SerializeError::InvalidRecord);
        }
        if claim.required.contains(claim.gid.0) {
            return Err(SerializeError::InvalidRecord);
        }
    }

    let mut scopes = tables.scopes.clone();
    scopes.sort_by_key(|s| s.scope_id);
    if scopes.is_empty() || scopes.len() > MAX_SCOPES {
        return Err(SerializeError::InvalidRecord);
    }
    if scopes.windows(2).any(|w| w[0].scope_id == w[1].scope_id) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut seen_paths = BTreeSet::new();
    for (index, scope) in scopes.iter_mut().enumerate() {
        let expected_id = u16::try_from(index).map_err(|_| SerializeError::Limit)?;
        if scope.scope_id != expected_id {
            return Err(SerializeError::InvalidRecord);
        }
        if index == 0 {
            if scope.parent_scope_id != 0 || scope.canon_path != "/" {
                return Err(SerializeError::InvalidRecord);
            }
        } else if scope.parent_scope_id as usize >= index {
            return Err(SerializeError::InvalidRecord);
        }
        if scope.flags != 0 || scope.stateless_epoch == 0 {
            return Err(SerializeError::ReservedBitsSet);
        }
        if scope.canon_path.is_empty()
            || scope.canon_path.contains('\0')
            || scope.canon_path != crate::normalize_scope_path(&scope.canon_path)
            || scope.canon_path.len() > u16::MAX as usize
        {
            return Err(SerializeError::InvalidRecord);
        }
        if !seen_paths.insert(scope.canon_path.clone()) {
            return Err(SerializeError::DuplicateSectionKey);
        }
        let expected_hash = wire::scope_path_hash64(&tables.domain_hash, &scope.canon_path);
        if scope.path_hash64 != expected_hash {
            return Err(SerializeError::InvalidRecord);
        }
        let _ = scope.scope_mode as u8;
    }

    let mut rules = tables.scope_role_rules.clone();
    rules.sort_by_key(|r| (r.scope_id, r.role_id));
    if rules.windows(2).any(|w| (w[0].scope_id, w[0].role_id) == (w[1].scope_id, w[1].role_id)) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    for rule in &rules {
        if usize::from(rule.scope_id) >= scopes.len() || rule.role_id > MAX_ROLE_ID {
            return Err(SerializeError::InvalidRecord);
        }
        if rule.allow.has_reserved_bits() || rule.guard_deny.has_reserved_bits() {
            return Err(SerializeError::ReservedBitsSet);
        }
    }

    let mut principals = tables.principals.clone();
    principals.sort_by_key(|p| (p.provider_slot, p.uid.get()));
    if principals
        .windows(2)
        .any(|w| (w[0].provider_slot, w[0].uid.get()) == (w[1].provider_slot, w[1].uid.get()))
    {
        return Err(SerializeError::DuplicateSectionKey);
    }
    let mut mapped_uids: BTreeSet<u64> = BTreeSet::new();
    let mut slot0_uids: BTreeSet<u64> = BTreeSet::new();
    for principal in &mut principals {
        if providers.binary_search_by_key(&principal.provider_slot, |p| p.provider_slot).is_err() {
            return Err(SerializeError::InvalidRecord);
        }
        if principal.flags
            & !(PRIN_FLAG_HAS_EXPLICIT_ROLES | PRIN_FLAG_HAS_DROP_ROLES)
            != 0
        {
            return Err(SerializeError::ReservedBitsSet);
        }
        if principal.provider_slot == 0 && principal.mapped_uid != principal.uid {
            return Err(SerializeError::InvalidRecord);
        }
        if !mapped_uids.insert(principal.mapped_uid.get()) {
            return Err(SerializeError::DuplicateSectionKey);
        }
        if principal.provider_slot == 0 {
            slot0_uids.insert(principal.uid.get());
        }
        let roles =
            sorted_unique_roles(&principal.active_roles, anon_role, "principal.active_roles")?;
        let count = roles.len();
        if count > u16::MAX as usize {
            return Err(SerializeError::TableCountOverflow("principal.active_roles"));
        }
        if (principal.flags & PRIN_FLAG_HAS_EXPLICIT_ROLES != 0) != (count != 0) {
            return Err(SerializeError::InvalidRecord);
        }
        principal.active_roles = roles;
        let mut overrides = principal.overrides.clone();
        overrides.sort_by_key(|o| o.scope_id);
        if overrides.windows(2).any(|w| w[0].scope_id == w[1].scope_id) {
            return Err(SerializeError::DuplicateSectionKey);
        }
        if overrides.len() > scopes.len() {
            return Err(SerializeError::InvalidRecord);
        }
        for ov in &overrides {
            if usize::from(ov.scope_id) >= scopes.len() {
                return Err(SerializeError::InvalidRecord);
            }
            if ov.allow.has_reserved_bits() || ov.deny.has_reserved_bits() {
                return Err(SerializeError::ReservedBitsSet);
            }
        }
        principal.overrides = overrides;
        if directory.user_name(principal.mapped_uid).is_none() {
            return Err(SerializeError::InvalidDirectory);
        }
    }
    for principal in &principals {
        if principal.provider_slot != 0 && slot0_uids.contains(&principal.mapped_uid.get()) {
            return Err(SerializeError::DuplicateSectionKey);
        }
    }

    let mut projections = tables.projections.clone();
    projections.sort_by_key(|p| (p.provider_slot, p.origin_gid.0));
    if projections
        .windows(2)
        .any(|w| (w[0].provider_slot, w[0].origin_gid.0) == (w[1].provider_slot, w[1].origin_gid.0))
    {
        return Err(SerializeError::DuplicateSectionKey);
    }
    for projection in &projections {
        if projection.provider_slot == 0
            || providers
                .binary_search_by_key(&projection.provider_slot, |p| p.provider_slot)
                .is_err()
        {
            return Err(SerializeError::InvalidRecord);
        }
    }

    let mut quota = tables.quota.clone();
    quota.bindings.sort_by_key(|b| b.selector_key());
    if quota.bindings.windows(2).any(|w| w[0].selector_key() == w[1].selector_key()) {
        return Err(SerializeError::DuplicateSectionKey);
    }
    quota.validate().map_err(|e| match e {
        QuotaError::DuplicateBinding => SerializeError::DuplicateSectionKey,
        _ => SerializeError::InvalidQuotaRecord,
    })?;
    validate_bindings_context(
        &quota.bindings,
        &providers,
        scopes.len(),
        &principals,
        anon_role,
    )
    .map_err(|_| SerializeError::InvalidQuotaRecord)?;

    let count_u32 = |n: usize, name: &'static str| -> Result<u32, SerializeError> {
        u32::try_from(n).map_err(|_| SerializeError::TableCountOverflow(name))
    };
    let provider_count = count_u32(providers.len(), "ProviderTable")?;
    let claim_count = count_u32(claims.len(), "ClaimTable")?;
    let scope_count = count_u32(scopes.len(), "ScopeTrieTable")?;
    let rule_count = count_u32(rules.len(), "ScopeRoleMatrix")?;
    let principal_count = count_u32(principals.len(), "PrincipalTable")?;
    let projection_count = count_u32(projections.len(), "ProjectionTable")?;
    let quota_profile_count = count_u32(quota.profiles.len(), "QuotaProfileTable")?;
    let quota_binding_count = count_u32(quota.bindings.len(), "QuotaBindingTable")?;
    if !(crate::wire::MIN_QUOTA_PROFILES..=crate::wire::MAX_QUOTA_PROFILES)
        .contains(&quota.profiles.len())
    {
        return Err(SerializeError::InvalidQuotaRecord);
    }

    let mut arena: Vec<u8> = Vec::new();
    let mut prefix = [0u8; DIRECTORY_PREFIX_LEN];
    prefix[..8].copy_from_slice(DIRECTORY_MAGIC);
    prefix[8..12].copy_from_slice(
        &u32::try_from(directory.groups().len()).map_err(|_| SerializeError::Limit)?.to_le_bytes(),
    );
    prefix[12..16].copy_from_slice(&principal_count.to_le_bytes());
    if directory.sequence() == 0 {
        return Err(SerializeError::InvalidDirectory);
    }
    prefix[16..24].copy_from_slice(&directory.sequence().to_le_bytes());
    prefix[24..56].copy_from_slice(directory.digest());
    append_bytes(&mut arena, &prefix)?;
    for principal in &principals {
        let label =
            directory.user_name(principal.mapped_uid).ok_or(SerializeError::InvalidDirectory)?;
        if !(LABEL_MIN_LEN..=LABEL_MAX_LEN).contains(&label.len())
            || !crypto::identity::valid_name(label)
        {
            return Err(SerializeError::InvalidDirectory);
        }
        let mut entry = Vec::new();
        entry.try_reserve_exact(1 + label.len()).map_err(|_| SerializeError::Allocation)?;
        entry.push(label.len() as u8);
        entry.extend_from_slice(label.as_bytes());
        append_bytes(&mut arena, &entry)?;
    }
    for &(gid, name) in directory.groups() {
        if !(LABEL_MIN_LEN..=LABEL_MAX_LEN).contains(&name.len())
            || !crypto::identity::valid_name(name)
        {
            return Err(SerializeError::InvalidDirectory);
        }
        let mut entry = Vec::new();
        entry.try_reserve_exact(9 + name.len()).map_err(|_| SerializeError::Allocation)?;
        entry.extend_from_slice(&gid.0.to_le_bytes());
        entry.push(name.len() as u8);
        entry.extend_from_slice(name.as_bytes());
        append_bytes(&mut arena, &entry)?;
    }

    let mut default_role_offsets = Vec::new();
    default_role_offsets
        .try_reserve_exact(providers.len())
        .map_err(|_| SerializeError::Allocation)?;
    for roles in &provider_default_roles {
        if roles.is_empty() {
            default_role_offsets.push((0u32, 0u16));
        } else {
            let offset =
                u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
            for &role in roles {
                append_bytes(&mut arena, &role.to_le_bytes())?;
            }
            let count = u16::try_from(roles.len())
                .map_err(|_| SerializeError::TableCountOverflow("provider.default_roles"))?;
            default_role_offsets.push((offset, count));
        }
    }

    let mut ceiling_refs = Vec::new();
    ceiling_refs.try_reserve_exact(providers.len()).map_err(|_| SerializeError::Allocation)?;
    let mut dedup = BTreeMap::new();
    for provider in &providers {
        ceiling_refs.push(append_set(&mut arena, &provider.group_ceiling, &mut dedup)?);
    }

    let mut claim_refs = Vec::new();
    claim_refs.try_reserve_exact(claims.len()).map_err(|_| SerializeError::Allocation)?;
    let mut dedup = BTreeMap::new();
    for claim in &claims {
        claim_refs.push(append_set(&mut arena, &claim.required, &mut dedup)?);
    }

    let mut scope_paths = Vec::new();
    scope_paths.try_reserve_exact(scopes.len()).map_err(|_| SerializeError::Allocation)?;
    for scope in &scopes {
        let offset = u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let len = u16::try_from(scope.canon_path.len())
            .map_err(|_| SerializeError::TableCountOverflow("scope.canon_path"))?;
        append_bytes(&mut arena, scope.canon_path.as_bytes())?;
        scope_paths.push((offset, len));
    }

    let mut principal_blobs = Vec::new();
    principal_blobs.try_reserve_exact(principals.len()).map_err(|_| SerializeError::Allocation)?;
    for principal in &principals {
        if principal.active_roles.is_empty() && principal.overrides.is_empty() {
            principal_blobs.push((0u32, 0u32, 0u32));
        } else {
            let offset =
                u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
            for &role in &principal.active_roles {
                append_bytes(&mut arena, &role.to_le_bytes())?;
            }
            for ov in &principal.overrides {
                let mut rec = [0u8; USER_OVERRIDE_REC_LEN];
                rec[0..2].copy_from_slice(&ov.scope_id.to_le_bytes());
                rec[2..4].copy_from_slice(&ov.allow.0.to_le_bytes());
                rec[4..6].copy_from_slice(&ov.deny.0.to_le_bytes());
                append_bytes(&mut arena, &rec)?;
            }
            let role_count = u32::try_from(principal.active_roles.len())
                .map_err(|_| SerializeError::TableCountOverflow("principal.active_roles"))?;
            let override_count = u32::try_from(principal.overrides.len())
                .map_err(|_| SerializeError::TableCountOverflow("principal.overrides"))?;
            principal_blobs.push((offset, role_count, override_count));
        }
    }

    let mut projected_refs = Vec::new();
    projected_refs.try_reserve_exact(principals.len()).map_err(|_| SerializeError::Allocation)?;
    let mut dedup = BTreeMap::new();
    for principal in &principals {
        projected_refs.push(append_set(&mut arena, &principal.projected_groups, &mut dedup)?);
    }

    let arena_byte_len =
        u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
    if arena.len() > MAX_ARENA_BYTES {
        return Err(SerializeError::Limit);
    }
    let layout = wire::section_layout(
        provider_count,
        claim_count,
        scope_count,
        rule_count,
        principal_count,
        projection_count,
        quota_profile_count,
        quota_binding_count,
        arena_byte_len,
    )
    .ok_or(SerializeError::Limit)?;
    if layout.end > MAX_IMAGE_BYTES {
        return Err(SerializeError::Limit);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(layout.end).map_err(|_| SerializeError::Allocation)?;
    out.resize(layout.end, 0);

    for (index, provider) in providers.iter().enumerate() {
        let start = layout.providers.start + index * PROVIDER_REC_LEN;
        let row = &mut out[start..start + PROVIDER_REC_LEN];
        row[0..2].copy_from_slice(&provider.provider_slot.to_le_bytes());
        row[2] = u8::from(provider.enabled);
        row[3] = u8::from(provider.crl_fail_closed);
        row[4..20].copy_from_slice(&provider.provider_domain_hash);
        row[20..28].copy_from_slice(&ceiling_refs[index].to_bytes());
        row[28..30].copy_from_slice(&provider.allowed_perm_ceiling.0.to_le_bytes());
        let (offset, count) = default_role_offsets[index];
        row[30..32].copy_from_slice(&count.to_le_bytes());
        row[32..36].copy_from_slice(&offset.to_le_bytes());
        row[36..40].copy_from_slice(&provider.max_crl_staleness_sec.to_le_bytes());
    }
    for (index, claim) in claims.iter().enumerate() {
        let start = layout.claims.start + index * CLAIM_REC_LEN;
        let row = &mut out[start..start + CLAIM_REC_LEN];
        row[0..2].copy_from_slice(&claim.provider_slot.to_le_bytes());
        row[2..4].copy_from_slice(&claim.role_id.to_le_bytes());
        row[8..16].copy_from_slice(&claim.gid.0.to_le_bytes());
        row[16..24].copy_from_slice(&claim_refs[index].to_bytes());
    }
    for (index, scope) in scopes.iter().enumerate() {
        let start = layout.scopes.start + index * SCOPE_REC_LEN;
        let row = &mut out[start..start + SCOPE_REC_LEN];
        row[0..8].copy_from_slice(&scope.path_hash64.to_le_bytes());
        row[8..10].copy_from_slice(&scope.parent_scope_id.to_le_bytes());
        row[10..12].copy_from_slice(&scope.scope_id.to_le_bytes());
        row[12] = scope.scope_mode as u8;
        row[14..16].copy_from_slice(&scope.stateless_epoch.to_le_bytes());
        row[16..20].copy_from_slice(&scope_paths[index].0.to_le_bytes());
        row[20..22].copy_from_slice(&scope_paths[index].1.to_le_bytes());
    }
    for (index, rule) in rules.iter().enumerate() {
        let start = layout.rules.start + index * RULE_REC_LEN;
        let row = &mut out[start..start + RULE_REC_LEN];
        row[0..2].copy_from_slice(&rule.scope_id.to_le_bytes());
        row[2..4].copy_from_slice(&rule.role_id.to_le_bytes());
        row[4..6].copy_from_slice(&rule.allow.0.to_le_bytes());
        row[6..8].copy_from_slice(&rule.guard_deny.0.to_le_bytes());
    }
    for (index, principal) in principals.iter().enumerate() {
        let start = layout.principals.start + index * PRINCIPAL_REC_LEN;
        let row = &mut out[start..start + PRINCIPAL_REC_LEN];
        row[0..2].copy_from_slice(&principal.provider_slot.to_le_bytes());
        row[2..4].copy_from_slice(&principal.flags.to_le_bytes());
        row[4..12].copy_from_slice(&principal.uid.get().to_le_bytes());
        row[12..20].copy_from_slice(&principal.mapped_uid.get().to_le_bytes());
        row[20..28].copy_from_slice(&projected_refs[index].to_bytes());
        let (offset, role_count, override_count) = principal_blobs[index];
        row[28..32].copy_from_slice(&offset.to_le_bytes());
        row[32..36].copy_from_slice(&role_count.to_le_bytes());
        row[36..40].copy_from_slice(&override_count.to_le_bytes());
    }
    for (index, profile) in quota.profiles.iter().enumerate() {
        let start = layout.quota_profiles.start + index * QUOTA_PROFILE_REC_LEN;
        out[start..start + QUOTA_PROFILE_REC_LEN].copy_from_slice(&profile.encode_le());
    }
    for (index, binding) in quota.bindings.iter().enumerate() {
        let start = layout.quota_bindings.start + index * QUOTA_BINDING_REC_LEN;
        out[start..start + QUOTA_BINDING_REC_LEN].copy_from_slice(&binding.encode_le());
    }
    for (index, projection) in projections.iter().enumerate() {
        let start = layout.projections.start + index * PROJECTION_REC_LEN;
        let row = &mut out[start..start + PROJECTION_REC_LEN];
        row[0..2].copy_from_slice(&projection.provider_slot.to_le_bytes());
        row[2..10].copy_from_slice(&projection.origin_gid.0.to_le_bytes());
        row[10..18].copy_from_slice(&projection.serving_gid.0.to_le_bytes());
    }
    out[layout.arena.clone()].copy_from_slice(&arena);

    {
        let header = &mut out[..HEADER_LEN];
        header[0..8].copy_from_slice(wire::MAGIC);
        header[10..12].copy_from_slice(&params.issuer_kid.to_le_bytes());
        header[12..16].copy_from_slice(&params.flags.to_le_bytes());
        header[16..24].copy_from_slice(&params.policy_seq.to_le_bytes());
        header[24..26].copy_from_slice(&params.issued_epoch.to_le_bytes());
        header[26..28].copy_from_slice(&params.min_valid_epoch.to_le_bytes());
        header[28..30].copy_from_slice(&tables.anon_perm_ceiling.0.to_le_bytes());
        header[30..32].copy_from_slice(
            &(if anon_role.is_some() { ANON_FLAG_HAS_ROLE } else { 0 }).to_le_bytes(),
        );
        header[32..48].copy_from_slice(&tables.domain_hash);
        header[48..52].copy_from_slice(&provider_count.to_le_bytes());
        header[52..56].copy_from_slice(&claim_count.to_le_bytes());
        header[56..60].copy_from_slice(&scope_count.to_le_bytes());
        header[60..64].copy_from_slice(&rule_count.to_le_bytes());
        header[64..68].copy_from_slice(&principal_count.to_le_bytes());
        header[68..72].copy_from_slice(&projection_count.to_le_bytes());
        header[72..76].copy_from_slice(&quota_profile_count.to_le_bytes());
        header[76..80].copy_from_slice(&quota_binding_count.to_le_bytes());
        header[80..84].copy_from_slice(&arena_byte_len.to_le_bytes());
        header[84..86].copy_from_slice(&anon_role.unwrap_or(0).to_le_bytes());
        header[88..104].copy_from_slice(pin.key.issuer_id.as_bytes());
    }
    let digest = body_digest(&out[HEADER_LEN..]);
    out[112..144].copy_from_slice(&digest);
    let signature = signer.sign(signing_seed, wire::SIG_LABEL, &out[..wire::SIGNED_HEADER_LEN]);
    out[144..208].copy_from_slice(&signature);

    let check = decode_canonical::<DalekEd25519>(
        &DalekEd25519,
        &out,
        &pin.domain.0,
        params.policy_seq,
        None,
        pin,
        directory,
        LimitsConfig::canonical(),
        false,
    );
    if let Err(error) = check {
        return Err(match error {
            RbacError::Limit | RbacError::Set(_) => SerializeError::Limit,
            RbacError::InvalidDirectory => SerializeError::InvalidDirectory,
            RbacError::InvalidQuotaRecord => SerializeError::InvalidQuotaRecord,
            RbacError::ReservedBitsSet => SerializeError::ReservedBitsSet,
            RbacError::Allocation => SerializeError::Allocation,
            _ => SerializeError::InvalidRecord,
        });
    }
    Ok(out)
}
