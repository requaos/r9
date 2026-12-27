//! Versioned quantitative quota policy records (R9RBAC02 extension).

use alloc::vec::Vec;

use crate::{
    ANON_UID, DecodedPolicy, PermMask, PolicyScopeIndex, ResolvedPrincipalCtx,
};

pub const RBAC_MAGIC_V2: &[u8; 8] = b"R9RBAC02";
pub const RBAC_VERSION_V2: u16 = 2;
pub const QUOTA_EXT_MAGIC: &[u8; 8] = b"R9QE0001";
pub const QUOTA_EXT_HEADER_LEN: usize = 32;
pub const QUOTA_PROFILE_WIRE_LEN: usize = 24;
pub const QUOTA_BINDING_WIRE_LEN: usize = 16;
pub const QUOTA_UNLIMITED_ID: u16 = 0;
pub const QUOTA_DEFAULT_ANON_ID: u16 = 1;
pub const QUOTA_INVALID_ID: u16 = 0xFFFF;

pub const QUOTA_FLAG_ELASTIC_BORROW: u8 = 1 << 0;
pub const QUOTA_FLAG_HARD_REJECT: u8 = 1 << 1;
pub const QUOTA_FLAG_DENY_BULK_ON_CONGESTION: u8 = 1 << 2;
pub const QUOTA_KNOWN_FLAGS: u8 = 0x07;
pub const QUOTA_QOS_CRITICAL: u8 = 0;
pub const QUOTA_QOS_MEMBER: u8 = 1;
pub const QUOTA_QOS_FEDERATED: u8 = 2;
pub const QUOTA_QOS_SCAVENGER: u8 = 3;
pub const QUOTA_MAX_PROFILES: usize = 0xFFFF;
pub const MAX_EXT_CREDIT_WIRE: u32 = (1 << 30) - 1;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct QuotaProfileId(pub u16);

impl QuotaProfileId {
    pub const UNLIMITED: Self = Self(QUOTA_UNLIMITED_ID);
    pub const DEFAULT_ANON: Self = Self(QUOTA_DEFAULT_ANON_ID);
    pub const INVALID: Self = Self(QUOTA_INVALID_ID);

    pub const fn raw(self) -> u16 {
        self.0
    }

    pub fn validate(self, profile_count: usize) -> Result<Self, QuotaError> {
        if self.0 == QUOTA_INVALID_ID || self.0 as usize >= profile_count {
            Err(QuotaError::InvalidQuotaId)
        } else {
            Ok(self)
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct QuotaProfile {
    pub sustained_bps: u64,
    pub burst_bytes: u32,
    pub max_iops: u32,
    pub max_stateful_fids: u16,
    pub qos_class: u8,
    pub flags: u8,
}

impl QuotaProfile {
    pub const fn unlimited() -> Self {
        Self {
            sustained_bps: u64::MAX,
            burst_bytes: u32::MAX,
            max_iops: u32::MAX,
            max_stateful_fids: u16::MAX,
            qos_class: QUOTA_QOS_CRITICAL,
            flags: 0,
        }
    }

    pub const fn default_anon() -> Self {
        Self {
            sustained_bps: 2_097_152,
            burst_bytes: 262_144,
            max_iops: 120,
            max_stateful_fids: 0,
            qos_class: QUOTA_QOS_SCAVENGER,
            flags: QUOTA_FLAG_DENY_BULK_ON_CONGESTION,
        }
    }

    pub const fn is_elastic(&self) -> bool {
        (self.flags & QUOTA_FLAG_ELASTIC_BORROW) != 0
    }

    pub const fn is_hard_reject(&self) -> bool {
        (self.flags & QUOTA_FLAG_HARD_REJECT) != 0
    }

    pub const fn deny_bulk_on_congestion(&self) -> bool {
        (self.flags & QUOTA_FLAG_DENY_BULK_ON_CONGESTION) != 0
    }

    pub fn validate(&self) -> Result<(), QuotaError> {
        if self.qos_class > QUOTA_QOS_SCAVENGER {
            return Err(QuotaError::InvalidQosClass);
        }
        if self.flags & !QUOTA_KNOWN_FLAGS != 0 {
            return Err(QuotaError::ReservedFlags);
        }
        Ok(())
    }

    /// Lattice join (role grant union): most permissive component-wise.
    pub fn join(self, other: Self) -> Self {
        if self == Self::unlimited() || other == Self::unlimited() {
            return Self::unlimited();
        }
        Self {
            sustained_bps: self.sustained_bps.max(other.sustained_bps),
            burst_bytes: self.burst_bytes.max(other.burst_bytes),
            max_iops: self.max_iops.max(other.max_iops),
            max_stateful_fids: self.max_stateful_fids.max(other.max_stateful_fids),
            qos_class: self.qos_class.min(other.qos_class),
            flags: (self.flags | other.flags) & QUOTA_KNOWN_FLAGS,
        }
    }

    /// Lattice meet (narrow/guardrail/provider ceiling): least permissive.
    pub fn meet(self, ceiling: Self) -> Self {
        let elastic = (self.flags & ceiling.flags) & QUOTA_FLAG_ELASTIC_BORROW;
        let strict = (self.flags | ceiling.flags)
            & (QUOTA_FLAG_HARD_REJECT | QUOTA_FLAG_DENY_BULK_ON_CONGESTION);
        Self {
            sustained_bps: self.sustained_bps.min(ceiling.sustained_bps),
            burst_bytes: self.burst_bytes.min(ceiling.burst_bytes),
            max_iops: self.max_iops.min(ceiling.max_iops),
            max_stateful_fids: self.max_stateful_fids.min(ceiling.max_stateful_fids),
            qos_class: self.qos_class.max(ceiling.qos_class),
            flags: elastic | strict,
        }
    }

    pub fn encode_le(&self) -> [u8; QUOTA_PROFILE_WIRE_LEN] {
        let mut out = [0u8; QUOTA_PROFILE_WIRE_LEN];
        out[0..8].copy_from_slice(&self.sustained_bps.to_le_bytes());
        out[8..12].copy_from_slice(&self.burst_bytes.to_le_bytes());
        out[12..16].copy_from_slice(&self.max_iops.to_le_bytes());
        out[16..18].copy_from_slice(&self.max_stateful_fids.to_le_bytes());
        out[18] = self.qos_class;
        out[19] = self.flags & QUOTA_KNOWN_FLAGS;
        out
    }

    pub fn decode_le(bytes: &[u8]) -> Result<Self, QuotaError> {
        if bytes.len() != QUOTA_PROFILE_WIRE_LEN {
            return Err(QuotaError::TruncatedRecord);
        }
        if bytes[20..24] != [0, 0, 0, 0] {
            return Err(QuotaError::NonZeroReserved);
        }
        let profile = Self {
            sustained_bps: u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]),
            burst_bytes: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            max_iops: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            max_stateful_fids: u16::from_le_bytes([bytes[16], bytes[17]]),
            qos_class: bytes[18],
            flags: bytes[19],
        };
        profile.validate()?;
        Ok(profile)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum QuotaBindingKind {
    RoleDefault = 0,
    ProviderCeiling = 1,
    ScopeGuardrail = 2,
    PrincipalOverride = 3,
    RoleScopeQuota = 4,
    ScopeDefault = 5,
}

impl QuotaBindingKind {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::RoleDefault),
            1 => Some(Self::ProviderCeiling),
            2 => Some(Self::ScopeGuardrail),
            3 => Some(Self::PrincipalOverride),
            4 => Some(Self::RoleScopeQuota),
            5 => Some(Self::ScopeDefault),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct QuotaBinding {
    pub kind: QuotaBindingKind,
    pub scope_id: u16,
    pub provider_slot: u16,
    pub subject_id: u16,
    pub principal_uid: u32,
    pub quota_id: QuotaProfileId,
}

impl QuotaBinding {
    fn sort_key(&self) -> (u8, u16, u16, u16, u32, u16) {
        (
            self.kind as u8,
            self.scope_id,
            self.provider_slot,
            self.subject_id,
            self.principal_uid,
            self.quota_id.0,
        )
    }

    pub fn encode_le(&self) -> [u8; QUOTA_BINDING_WIRE_LEN] {
        let mut out = [0u8; QUOTA_BINDING_WIRE_LEN];
        out[0] = self.kind as u8;
        out[2..4].copy_from_slice(&self.scope_id.to_le_bytes());
        out[4..6].copy_from_slice(&self.provider_slot.to_le_bytes());
        out[6..8].copy_from_slice(&self.subject_id.to_le_bytes());
        out[8..12].copy_from_slice(&self.principal_uid.to_le_bytes());
        out[12..14].copy_from_slice(&self.quota_id.0.to_le_bytes());
        out
    }

    pub fn decode_le(bytes: &[u8]) -> Result<Self, QuotaError> {
        if bytes.len() != QUOTA_BINDING_WIRE_LEN {
            return Err(QuotaError::TruncatedRecord);
        }
        if bytes[1] != 0 || bytes[14..16] != [0, 0] {
            return Err(QuotaError::NonZeroReserved);
        }
        let kind = QuotaBindingKind::from_u8(bytes[0]).ok_or(QuotaError::InvalidBindingKind)?;
        Ok(Self {
            kind,
            scope_id: u16::from_le_bytes([bytes[2], bytes[3]]),
            provider_slot: u16::from_le_bytes([bytes[4], bytes[5]]),
            subject_id: u16::from_le_bytes([bytes[6], bytes[7]]),
            principal_uid: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            quota_id: QuotaProfileId(u16::from_le_bytes([bytes[12], bytes[13]])),
        })
    }

    fn validate_shape(&self, profile_count: usize) -> Result<(), QuotaError> {
        self.quota_id.validate(profile_count)?;
        let zero_provider = self.provider_slot == 0;
        let zero_subject = self.subject_id == 0;
        let zero_principal = self.principal_uid == 0;
        match self.kind {
            QuotaBindingKind::RoleDefault => {
                if self.scope_id != QUOTA_INVALID_ID || !zero_provider || !zero_principal {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::ProviderCeiling => {
                if self.scope_id != QUOTA_INVALID_ID || !zero_subject || !zero_principal {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::ScopeGuardrail | QuotaBindingKind::ScopeDefault => {
                if self.scope_id == QUOTA_INVALID_ID || !zero_provider || !zero_subject || !zero_principal {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::PrincipalOverride => {
                if !zero_subject {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
            QuotaBindingKind::RoleScopeQuota => {
                if self.scope_id == QUOTA_INVALID_ID || !zero_provider || !zero_principal {
                    return Err(QuotaError::InvalidBindingShape);
                }
            }
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum QuotaError {
    TruncatedRecord,
    NonZeroReserved,
    InvalidQosClass,
    ReservedFlags,
    InvalidQuotaId,
    InvalidBindingKind,
    InvalidBindingShape,
    DuplicateProfile,
    DuplicateBinding,
    UnsortedBinding,
    MissingCanonicalProfile,
    BadExtensionHeader,
    CountOverflow,
    SectionOutOfBounds,
    InvalidQuantity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuotaPolicy {
    pub profiles: Vec<QuotaProfile>,
    pub bindings: Vec<QuotaBinding>,
}

impl Default for QuotaPolicy {
    fn default() -> Self {
        Self::default_v1()
    }
}

impl QuotaPolicy {
    pub fn default_v1() -> Self {
        Self {
            profiles: alloc::vec![QuotaProfile::unlimited(), QuotaProfile::default_anon()],
            bindings: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), QuotaError> {
        if self.profiles.len() > QUOTA_MAX_PROFILES || self.profiles.is_empty() {
            return Err(QuotaError::CountOverflow);
        }
        if self.profiles.len() < 2 {
            return Err(QuotaError::MissingCanonicalProfile);
        }
        if self.profiles[0] != QuotaProfile::unlimited()
            || self.profiles[1] != QuotaProfile::default_anon()
        {
            return Err(QuotaError::MissingCanonicalProfile);
        }
        for (index, profile) in self.profiles.iter().enumerate() {
            profile.validate()?;
            if index >= 2
                && self.profiles[2..index].iter().any(|previous| previous == profile)
            {
                return Err(QuotaError::DuplicateProfile);
            }
        }
        let mut previous: Option<(u8, u16, u16, u16, u32, u16)> = None;
        for binding in &self.bindings {
            binding.validate_shape(self.profiles.len())?;
            let key = binding.sort_key();
            if let Some(prev) = previous {
                if key == prev {
                    return Err(QuotaError::DuplicateBinding);
                }
                if key < prev {
                    return Err(QuotaError::UnsortedBinding);
                }
            }
            previous = Some(key);
        }
        Ok(())
    }

    pub fn profile(&self, id: QuotaProfileId) -> Result<&QuotaProfile, QuotaError> {
        id.validate(self.profiles.len())?;
        Ok(&self.profiles[id.0 as usize])
    }

    fn profile_value(&self, id: QuotaProfileId) -> Result<QuotaProfile, QuotaError> {
        Ok(*self.profile(id)?)
    }

    fn intern_match(&self, profile: QuotaProfile) -> Option<QuotaProfileId> {
        self.profiles
            .iter()
            .position(|candidate| *candidate == profile)
            .and_then(|index| u16::try_from(index).ok())
            .map(QuotaProfileId)
    }

    fn matching_profiles(
        &self,
        predicate: impl Fn(&QuotaBinding) -> bool,
    ) -> impl Iterator<Item = &QuotaBinding> {
        self.bindings.iter().filter(move |binding| predicate(binding))
    }

    fn scope_chain(policy: &DecodedPolicy, scope_id: u16) -> Vec<u16> {
        let mut chain = Vec::new();
        let mut current = scope_id;
        for _ in 0..(policy.scopes.len() + 1) {
            chain.push(current);
            if current == 0 {
                break;
            }
            let Some(scope) = policy.scopes.get(current as usize) else {
                break;
            };
            if scope.scope_id != current || scope.parent_scope_id == current {
                break;
            }
            current = scope.parent_scope_id;
        }
        chain
    }

    pub fn effective_quota(
        &self,
        policy: &DecodedPolicy,
        ctx: &ResolvedPrincipalCtx,
        scope_id: u16,
    ) -> Result<QuotaProfile, QuotaError> {
        let chain = Self::scope_chain(policy, scope_id);
        let mut derived: Option<QuotaProfile> = None;
        let mut has_role_quota = false;
        for &role in ctx.active_roles() {
            let mut role_profile = None;
            for binding in self.matching_profiles(|b| {
                b.kind == QuotaBindingKind::RoleDefault && b.subject_id == role
            }) {
                role_profile = Some(self.profile_value(binding.quota_id)?);
                has_role_quota = true;
            }
            for binding in self.matching_profiles(|b| {
                b.kind == QuotaBindingKind::RoleScopeQuota
                    && b.subject_id == role
                    && chain.contains(&b.scope_id)
            }) {
                let ceiling = self.profile_value(binding.quota_id)?;
                role_profile = Some(match role_profile {
                    Some(existing) => existing.meet(ceiling),
                    None => ceiling,
                });
                has_role_quota = true;
            }
            let contribution = role_profile.unwrap_or_else(QuotaProfile::unlimited);
            derived = Some(match derived {
                Some(existing) => existing.join(contribution),
                None => contribution,
            });
        }
        let mut derived = derived.unwrap_or_else(QuotaProfile::unlimited);
        for binding in self.matching_profiles(|b| {
            b.kind == QuotaBindingKind::ScopeDefault && chain.first() == Some(&b.scope_id)
        }) {
            let scope_profile = self.profile_value(binding.quota_id)?;
            derived = if has_role_quota { derived.meet(scope_profile) } else { scope_profile };
        }
        let exact_override = self
            .matching_profiles(|b| {
                b.kind == QuotaBindingKind::PrincipalOverride
                    && b.provider_slot == ctx.provider_slot
                    && b.principal_uid == ctx.principal_uid
                    && b.scope_id == scope_id
            })
            .last()
            .or_else(|| {
                self.matching_profiles(|b| {
                    b.kind == QuotaBindingKind::PrincipalOverride
                        && b.provider_slot == ctx.provider_slot
                        && b.principal_uid == ctx.principal_uid
                        && b.scope_id == QUOTA_INVALID_ID
                })
                .last()
            });
        if let Some(override_binding) = exact_override {
            derived = self.profile_value(override_binding.quota_id)?;
        }
        for &ancestor in &chain {
            for binding in self.matching_profiles(|b| {
                b.kind == QuotaBindingKind::ScopeGuardrail && b.scope_id == ancestor
            }) {
                derived = derived.meet(self.profile_value(binding.quota_id)?);
            }
        }
        for binding in self.matching_profiles(|b| {
            b.kind == QuotaBindingKind::ProviderCeiling && b.provider_slot == ctx.provider_slot
        }) {
            derived = derived.meet(self.profile_value(binding.quota_id)?);
        }
        if ctx.principal_uid == ANON_UID {
            derived = derived.meet(QuotaProfile::default_anon());
        }
        Ok(derived)
    }

    pub fn effective_permission(
        &self,
        policy: &DecodedPolicy,
        ctx: &ResolvedPrincipalCtx,
        scope_id: u16,
    ) -> Result<EffectivePermission, QuotaError> {
        let index = PolicyScopeIndex::new(policy);
        let perm_mask = ctx.evaluate_scope(&index, scope_id);
        let quota = self.effective_quota(policy, ctx, scope_id)?;
        let quota_id = self.intern_match(quota).unwrap_or(QuotaProfileId::INVALID);
        Ok(EffectivePermission { perm_mask, quota_id, quota })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct EffectivePermission {
    pub perm_mask: PermMask,
    pub quota_id: QuotaProfileId,
    pub quota: QuotaProfile,
}

/// Overflow-checked canonical quantity parser shared by nixcfg and domctl.
pub fn parse_quantity(raw: &str) -> Result<u64, QuotaError> {
    if raw.is_empty() {
        return Err(QuotaError::InvalidQuantity);
    }
    let bytes = raw.as_bytes();
    let mut digits_end = 0usize;
    while digits_end < bytes.len() && bytes[digits_end].is_ascii_digit() {
        digits_end += 1;
    }
    if digits_end == 0 {
        return Err(QuotaError::InvalidQuantity);
    }
    let suffix = &raw[digits_end..];
    let multiplier: u64 = match suffix {
        "" => 1,
        "K" | "KiB" => 1024,
        "M" | "MiB" => 1024 * 1024,
        "G" | "GiB" => 1024 * 1024 * 1024,
        "T" | "TiB" => 1024u64 * 1024 * 1024 * 1024,
        _ => return Err(QuotaError::InvalidQuantity),
    };
    let mut value: u64 = 0;
    for &digit in &bytes[..digits_end] {
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add((digit - b'0') as u64))
            .ok_or(QuotaError::InvalidQuantity)?;
    }
    value.checked_mul(multiplier).ok_or(QuotaError::InvalidQuantity)
}

pub fn parse_qos_class(raw: &str) -> Result<u8, QuotaError> {
    match raw {
        "critical" | "0" => Ok(QUOTA_QOS_CRITICAL),
        "member" | "1" => Ok(QUOTA_QOS_MEMBER),
        "federated" | "2" => Ok(QUOTA_QOS_FEDERATED),
        "scavenger" | "3" => Ok(QUOTA_QOS_SCAVENGER),
        _ => Err(QuotaError::InvalidQuantity),
    }
}
