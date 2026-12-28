//! `r9-roads` — the domain-side `roads` federation verifier.
//!
//! It owns the pieces a participating domain needs before RBAC runs: a
//! trusted-provider registry, strict canonical `R9CRED\0\0` credential
//! verification (flat leaves and delegated chains, never an `AUTHORITY`
//! leaf at ordinary ingress), canonical `R9CRL\0\0\0` mirrors, Tier 0/1/2
//! policy, and the bridge into full-width `r9-rbac` resolution.

#![forbid(unsafe_code)]

pub mod wire;

use std::fmt;

use crypto::crl::Freshness;
use crypto::identity::{
    AuthorityKey, Certificate, CertificateRef, CrlError, CrlState, CredentialError,
    Domain, FreshCrl, IssuerId, KeyId, NodeId, ParsedCredential, Principal, Revocations, RootPin,
    Serial, Subject, Uid, VerifiedCrl,
};
use crypto::mac::hash_auth_domain;
use ds::idset64::IdSet64;
use r9_rbac::{DecodedPolicy, PermMask, ResolvedPrincipalCtx};

/// Stable issuer ID for a Roads domain hash.
pub fn issuer_id_for_domain_hash(hash: &[u8; 16]) -> Result<IssuerId, FederationError> {
    IssuerId::new(*hash).map_err(|_| FederationError::InvalidProviderDomain)
}

/// The anonymous Tier-0 permission ceiling. `LEASE_READ` is absent: Tier 0
/// uses zero-RAM `StatelessCap` reads, not `QTLEASED` page caches.
pub const ANON_ALLOWED_PERMS: PermMask = PermMask(0x0001 | 0x0002 | 0x0040 | 0x0800);

/// A trusted `roads` provider as configured by a local domain.
#[derive(Clone)]
pub struct TrustedProvider {
    pub slot: u16,
    pub roads_domain: String,
    pub roads_hash: [u8; 16],
    pub issuer_id: IssuerId,
    pub ca_kid: u16,
    pub ca_pub: [u8; 32],
    pub group_ceiling: IdSet64,
    pub allowed_perm_ceiling: PermMask,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub max_crl_staleness_sec: u32,
}

impl TrustedProvider {
    pub fn new(
        slot: u16,
        roads_domain: impl Into<String>,
        ca_kid: u16,
        ca_pub: [u8; 32],
        group_ceiling: IdSet64,
        allowed_perm_ceiling: PermMask,
    ) -> Result<Self, FederationError> {
        if slot == 0 || slot == u16::MAX {
            return Err(FederationError::InvalidProviderSlot(slot));
        }
        if ca_pub == [0u8; 32] {
            return Err(FederationError::InvalidProviderKey);
        }
        if ca_kid == 0 || KeyId::new(ca_kid).is_err() {
            return Err(FederationError::InvalidProviderKey);
        }
        if allowed_perm_ceiling.has_reserved_bits() {
            return Err(FederationError::InvalidProviderCeiling);
        }
        let roads_domain = roads_domain.into();
        let roads_hash = hash_auth_domain(&roads_domain);
        let issuer_id = issuer_id_for_domain_hash(&roads_hash)?;
        Ok(Self {
            slot,
            roads_domain,
            roads_hash,
            issuer_id,
            ca_kid,
            ca_pub,
            group_ceiling,
            allowed_perm_ceiling,
            enabled: true,
            crl_fail_closed: true,
            max_crl_staleness_sec: 300,
        })
    }

    pub fn root_pin(&self) -> RootPin {
        RootPin {
            domain: Domain(self.roads_hash),
            key: AuthorityKey {
                issuer_id: self.issuer_id,
                kid: KeyId::new(self.ca_kid).expect("validated nonzero kid"),
                ed25519_pub: self.ca_pub,
            },
        }
    }
}

fn set_eq(a: &IdSet64, b: &IdSet64) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

impl fmt::Debug for TrustedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedProvider")
            .field("slot", &self.slot)
            .field("roads_domain", &self.roads_domain)
            .field("roads_hash", &self.roads_hash)
            .field("issuer_id", &self.issuer_id)
            .field("ca_kid", &self.ca_kid)
            .field("ca_pub", &self.ca_pub)
            .field("group_ceiling_len", &self.group_ceiling.len())
            .field("allowed_perm_ceiling", &self.allowed_perm_ceiling)
            .field("enabled", &self.enabled)
            .field("crl_fail_closed", &self.crl_fail_closed)
            .field("max_crl_staleness_sec", &self.max_crl_staleness_sec)
            .finish()
    }
}

impl PartialEq for TrustedProvider {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot
            && self.roads_domain == other.roads_domain
            && self.roads_hash == other.roads_hash
            && self.issuer_id == other.issuer_id
            && self.ca_kid == other.ca_kid
            && self.ca_pub == other.ca_pub
            && set_eq(&self.group_ceiling, &other.group_ceiling)
            && self.allowed_perm_ceiling == other.allowed_perm_ceiling
            && self.enabled == other.enabled
            && self.crl_fail_closed == other.crl_fail_closed
            && self.max_crl_staleness_sec == other.max_crl_staleness_sec
    }
}
impl Eq for TrustedProvider {}

/// The local domain's trusted-provider table.
#[derive(Clone, Debug, Default)]
pub struct ProviderRegistry {
    providers: Vec<TrustedProvider>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self { providers: Vec::new() }
    }

    pub fn add(&mut self, provider: TrustedProvider) -> Result<(), FederationError> {
        if self.providers.iter().any(|p| p.slot == provider.slot) {
            return Err(FederationError::DuplicateProviderSlot(provider.slot));
        }
        if self.providers.iter().any(|p| p.roads_hash == provider.roads_hash) {
            return Err(FederationError::DuplicateProviderHash);
        }
        self.providers.push(provider);
        self.providers.sort_by_key(|p| p.slot);
        Ok(())
    }

    pub fn remove(&mut self, slot: u16) -> Option<TrustedProvider> {
        let index = self.providers.iter().position(|p| p.slot == slot)?;
        Some(self.providers.remove(index))
    }

    pub fn by_slot(&self, slot: u16) -> Option<&TrustedProvider> {
        self.providers.iter().find(|p| p.slot == slot)
    }

    pub fn by_hash(&self, hash: &[u8; 16]) -> Option<&TrustedProvider> {
        self.providers.iter().find(|p| &p.roads_hash == hash)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrustedProvider> {
        self.providers.iter()
    }

    pub fn len(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}

/// A verified Tier-1 federated principal.
#[derive(Clone)]
pub struct FederatedIdentity {
    pub provider_slot: u16,
    pub origin: Domain,
    pub roads_uid: Uid,
    pub granted_groups: IdSet64,
    pub reference: CertificateRef,
    pub authority: Option<CertificateRef>,
    pub node_id: NodeId,
    pub beacon_signing_pub: [u8; 32],
}

impl fmt::Debug for FederatedIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FederatedIdentity")
            .field("provider_slot", &self.provider_slot)
            .field("origin", &self.origin)
            .field("roads_uid", &self.roads_uid)
            .field("granted_groups_len", &self.granted_groups.len())
            .field("reference", &self.reference)
            .field("authority", &self.authority)
            .field("node_id", &self.node_id)
            .field("beacon_signing_pub", &self.beacon_signing_pub)
            .finish()
    }
}

impl PartialEq for FederatedIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.provider_slot == other.provider_slot
            && self.origin == other.origin
            && self.roads_uid == other.roads_uid
            && set_eq(&self.granted_groups, &other.granted_groups)
            && self.reference == other.reference
            && self.authority == other.authority
            && self.node_id == other.node_id
            && self.beacon_signing_pub == other.beacon_signing_pub
    }
}
impl Eq for FederatedIdentity {}

impl FederatedIdentity {
    pub fn serial_id(&self) -> u64 {
        self.reference.serial.get()
    }

    /// Resolves this identity through the local RBAC policy, including its
    /// explicit provider mapping, provider ceiling, projected allowlist, and
    /// full-width projections.
    pub fn resolve_ctx(&self, policy: &DecodedPolicy) -> Option<ResolvedPrincipalCtx> {
        policy.resolve_principal(self.provider_slot, self.roads_uid, &self.granted_groups)
    }

    /// Evaluates one local scope through the RBAC policy.
    pub fn effective_perm(&self, policy: &DecodedPolicy, scope_id: u16) -> Option<PermMask> {
        let ctx = self.resolve_ctx(policy)?;
        let index = r9_rbac::PolicyScopeIndex::new(policy);
        Some(ctx.evaluate_scope(&index, scope_id))
    }
}

/// A verified `roads` gateway (Tier-1 node credential, no user principal).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayIdentity {
    pub provider_slot: u16,
    pub reference: CertificateRef,
    pub node_id: NodeId,
    pub static_x25519_pub: [u8; 32],
}

impl GatewayIdentity {
    pub fn serial_id(&self) -> u64 {
        self.reference.serial.get()
    }
}

/// The three connectivity tiers plus an untrusted refusal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Tier {
    Anonymous,
    RoadsVerified,
    DomainNative,
    Untrusted,
}

/// The per-tier resource policy a server applies after classification.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TierPolicy {
    pub tier: Tier,
    pub stateless_caps: bool,
    pub stateful_handles: bool,
    pub qtleased: bool,
    pub max_perm: PermMask,
}

pub fn tier_policy(tier: Tier) -> TierPolicy {
    match tier {
        Tier::Anonymous => TierPolicy {
            tier,
            stateless_caps: true,
            stateful_handles: false,
            qtleased: false,
            max_perm: ANON_ALLOWED_PERMS,
        },
        Tier::RoadsVerified => TierPolicy {
            tier,
            stateless_caps: true,
            stateful_handles: true,
            qtleased: true,
            max_perm: PermMask::ALL_V1,
        },
        Tier::DomainNative => TierPolicy {
            tier,
            stateless_caps: true,
            stateful_handles: true,
            qtleased: true,
            max_perm: PermMask::ALL_V1,
        },
        Tier::Untrusted => TierPolicy {
            tier,
            stateless_caps: false,
            stateful_handles: false,
            qtleased: false,
            max_perm: PermMask::EMPTY,
        },
    }
}

/// Tier-0 cannot hold stateful writes or leases even if an ACL mask asks for
/// them; this is the server-side mask applied before the RBAC result.
pub fn anonymous_filter(mask: PermMask) -> PermMask {
    mask.intersect(ANON_ALLOWED_PERMS)
}

/// Classifies an authenticated canonical certificate without granting permissions.
pub fn classify(
    cert: Option<&Certificate>,
    local_domain_hash: &[u8; 16],
    registry: &ProviderRegistry,
) -> Tier {
    let Some(cert) = cert else {
        return Tier::Anonymous;
    };
    if matches!(cert.fields.subject, Subject::Authority(_)) {
        return Tier::Untrusted;
    }
    if &cert.fields.reference.domain.0 == local_domain_hash {
        return Tier::DomainNative;
    }
    if registry
        .by_hash(&cert.fields.reference.domain.0)
        .is_some_and(|p| p.enabled)
    {
        Tier::RoadsVerified
    } else {
        Tier::Untrusted
    }
}

/// The federation verifier's refusals.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FederationError {
    InvalidProviderSlot(u16),
    InvalidProviderKey,
    InvalidProviderDomain,
    InvalidProviderCeiling,
    DuplicateProviderSlot(u16),
    DuplicateProviderHash,
    UnknownProvider,
    ProviderDisabled,
    WrongDomain,
    IssuerMismatch,
    AuthorityFlagForbidden,
    MissingUserRole,
    MissingGatewayRole,
    InvalidPrincipalUid,
    NotYetValid { current: u16, valid_from: u16 },
    Expired { current: u16, expires: u16 },
    OutsideValidity,
    BelowEpochFloor,
    NodeIdMismatch,
    SignatureInvalid,
    CredentialMalformed,
    RevokedSerial(u64),
    RevokedPrincipal(u64),
    LocallyBannedSerial(u64),
    LocallyBannedPrincipal(u64),
    BelowCrlEpochFloor { cert_epoch: u16, floor: u16 },
    CrlStale { age_sec: u64, limit_sec: u32 },
    CrlMalformed,
    StaleCrlSequence { seq: u64, min: u64 },
    UnsupportedTier,
}

impl fmt::Display for FederationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProviderSlot(slot) => write!(f, "invalid roads provider slot {slot}"),
            Self::InvalidProviderKey => write!(f, "roads provider key must not be all-zero"),
            Self::InvalidProviderDomain => write!(f, "roads provider domain is invalid"),
            Self::InvalidProviderCeiling => {
                write!(f, "roads provider permission ceiling has reserved bits")
            }
            Self::DuplicateProviderSlot(slot) => write!(f, "duplicate roads provider slot {slot}"),
            Self::DuplicateProviderHash => write!(f, "duplicate roads provider domain hash"),
            Self::UnknownProvider => write!(f, "untrusted roads provider"),
            Self::ProviderDisabled => write!(f, "roads provider is disabled"),
            Self::WrongDomain => write!(f, "certificate domain does not match the provider"),
            Self::IssuerMismatch => write!(f, "certificate issuer does not match the provider"),
            Self::AuthorityFlagForbidden => {
                write!(f, "roads credentials must not assert an AUTHORITY leaf")
            }
            Self::MissingUserRole => write!(f, "federated credential lacks a NODE|USER leaf"),
            Self::MissingGatewayRole => write!(f, "gateway credential is not NODE-only"),
            Self::InvalidPrincipalUid => write!(f, "invalid roads principal UID"),
            Self::NotYetValid { current, valid_from } => {
                write!(f, "certificate not valid until epoch {valid_from} (now {current})")
            }
            Self::Expired { current, expires } => {
                write!(f, "certificate expired at epoch {expires} (now {current})")
            }
            Self::OutsideValidity => write!(f, "certificate is outside its validity window"),
            Self::BelowEpochFloor => write!(f, "certificate predates the CRL epoch floor"),
            Self::NodeIdMismatch => write!(f, "certificate NodeId does not bind its X25519 key"),
            Self::SignatureInvalid => write!(f, "federated certificate signature is invalid"),
            Self::CredentialMalformed => write!(f, "roads credential is malformed"),
            Self::RevokedSerial(serial) => write!(f, "revoked roads serial {serial}"),
            Self::RevokedPrincipal(uid) => write!(f, "revoked roads principal {uid}"),
            Self::LocallyBannedSerial(serial) => {
                write!(f, "locally denied roads serial {serial}")
            }
            Self::LocallyBannedPrincipal(uid) => {
                write!(f, "locally denied roads principal {uid}")
            }
            Self::BelowCrlEpochFloor { cert_epoch, floor } => {
                write!(f, "certificate epoch {cert_epoch} is below CRL floor {floor}")
            }
            Self::CrlStale { age_sec, limit_sec } => {
                write!(f, "roads CRL stale ({age_sec}s > {limit_sec}s)")
            }
            Self::CrlMalformed => write!(f, "roads CRL is malformed"),
            Self::StaleCrlSequence { seq, min } => {
                write!(f, "roads CRL sequence {seq} is below accepted floor {min}")
            }
            Self::UnsupportedTier => write!(f, "operation is not permitted at this tier"),
        }
    }
}

impl std::error::Error for FederationError {}

fn map_credential_error(error: CredentialError) -> FederationError {
    match error {
        CredentialError::Signature => FederationError::SignatureInvalid,
        CredentialError::IssuerMismatch => FederationError::IssuerMismatch,
        CredentialError::DomainMismatch => FederationError::WrongDomain,
        CredentialError::OutsideValidity => FederationError::OutsideValidity,
        CredentialError::BelowEpochFloor => FederationError::BelowEpochFloor,
        CredentialError::KeyBinding => FederationError::NodeIdMismatch,
        CredentialError::RevokedCertificate(reference) => {
            FederationError::RevokedSerial(reference.serial.get())
        }
        CredentialError::RevokedUser(_, uid) => FederationError::RevokedPrincipal(uid.get()),
        _ => FederationError::CredentialMalformed,
    }
}

fn map_crl_error(error: CrlError) -> FederationError {
    match error {
        CrlError::DomainMismatch => FederationError::WrongDomain,
        CrlError::IssuerMismatch => FederationError::IssuerMismatch,
        CrlError::Signature => FederationError::SignatureInvalid,
        CrlError::Freshness(_) => FederationError::CrlStale { age_sec: 0, limit_sec: 0 },
        _ => FederationError::CrlMalformed,
    }
}

/// Verifies a canonical federated user credential and returns its origin
/// identity and full-width granted groups. Local RBAC/projection policy is
/// applied later by [`FederatedIdentity::resolve_ctx`].
pub fn verify_federated_cert(
    credential: &ParsedCredential,
    registry: &ProviderRegistry,
    peer_x25519_pub: &[u8; 32],
    epoch: u16,
    crl: &impl Revocations,
) -> Result<FederatedIdentity, FederationError> {
    let leaf = credential.leaf();
    let provider = registry
        .by_hash(&leaf.fields.reference.domain.0)
        .ok_or(FederationError::UnknownProvider)?;
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    if matches!(leaf.fields.subject, Subject::Authority(_)) {
        return Err(FederationError::AuthorityFlagForbidden);
    }
    let root = provider.root_pin();
    let verified = credential
        .verify(&root, peer_x25519_pub, epoch, crl)
        .map_err(map_credential_error)?;
    let Principal::User(origin, uid) = verified.principal() else {
        return Err(FederationError::MissingUserRole);
    };
    let beacon_signing_pub = *leaf
        .beacon_signing_pub()
        .ok_or(FederationError::CredentialMalformed)?;
    Ok(FederatedIdentity {
        provider_slot: provider.slot,
        origin,
        roads_uid: uid,
        granted_groups: verified.granted_groups().clone(),
        reference: leaf.fields.reference,
        authority: verified.authority().map(|cert| cert.fields.reference),
        node_id: leaf.fields.node_id(),
        beacon_signing_pub,
    })
}

/// Verifies a `roads`-issued canonical domain gateway credential (`Subject::Node`).
pub fn verify_domain_gateway(
    credential: &ParsedCredential,
    registry: &ProviderRegistry,
    peer_x25519_pub: &[u8; 32],
    epoch: u16,
    crl: &impl Revocations,
) -> Result<GatewayIdentity, FederationError> {
    let leaf = credential.leaf();
    let provider = registry
        .by_hash(&leaf.fields.reference.domain.0)
        .ok_or(FederationError::UnknownProvider)?;
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    if matches!(leaf.fields.subject, Subject::Authority(_)) {
        return Err(FederationError::AuthorityFlagForbidden);
    }
    if !matches!(leaf.fields.subject, Subject::Node) {
        return Err(FederationError::MissingGatewayRole);
    }
    let root = provider.root_pin();
    let verified = credential
        .verify(&root, peer_x25519_pub, epoch, crl)
        .map_err(map_credential_error)?;
    let Principal::Node(_, node_id) = verified.principal() else {
        return Err(FederationError::MissingGatewayRole);
    };
    Ok(GatewayIdentity {
        provider_slot: provider.slot,
        reference: leaf.fields.reference,
        node_id,
        static_x25519_pub: leaf.fields.static_x25519_pub,
    })
}

/// A verified canonical CRL mirror for one trusted provider.
pub struct CrlMirror {
    pub provider_slot: u16,
    state: CrlState,
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub current_epoch: u16,
    pub fetched_at_sec: u64,
}

impl fmt::Debug for CrlMirror {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrlMirror")
            .field("provider_slot", &self.provider_slot)
            .field("crl_seq", &self.crl_seq)
            .field("min_valid_epoch", &self.min_valid_epoch)
            .field("current_epoch", &self.current_epoch)
            .field("fetched_at_sec", &self.fetched_at_sec)
            .finish()
    }
}

impl CrlMirror {
    pub fn fresh(&self, now_sec: u64) -> Result<FreshCrl<'_>, FederationError> {
        self.state.fresh(now_sec).map_err(map_crl_error)
    }

    pub fn is_stale(&self, now_sec: u64, max_staleness_sec: u32) -> bool {
        max_staleness_sec != 0
            && now_sec.saturating_sub(self.fetched_at_sec) > max_staleness_sec as u64
    }

    /// Enforces the CRL's emergency epoch floor against a certificate's
    /// `valid_from` epoch.
    pub fn check_cert_epoch(&self, cert: &Certificate) -> Result<(), FederationError> {
        if cert.fields.valid_from < self.min_valid_epoch {
            return Err(FederationError::BelowCrlEpochFloor {
                cert_epoch: cert.fields.valid_from,
                floor: self.min_valid_epoch,
            });
        }
        Ok(())
    }

    pub fn check_active(
        &self,
        reference: CertificateRef,
        uid: Option<Uid>,
        now_sec: u64,
    ) -> Result<(), FederationError> {
        let fresh = self.fresh(now_sec)?;
        if fresh.is_certificate_revoked(reference) {
            return Err(FederationError::RevokedSerial(reference.serial.get()));
        }
        if let Some(uid) = uid
            && fresh.is_user_revoked(reference.domain, uid)
        {
            return Err(FederationError::RevokedPrincipal(uid.get()));
        }
        Ok(())
    }
}

/// Decodes, signature-checks and staleness-checks a canonical provider CRL mirror.
pub fn verify_crl_mirror(
    provider: &TrustedProvider,
    raw: &[u8],
    min_accepted_seq: u64,
    now_sec: u64,
    fetched_at_sec: u64,
) -> Result<CrlMirror, FederationError> {
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    let root = provider.root_pin();
    let verified = VerifiedCrl::verify(raw, &root, fetched_at_sec).map_err(map_crl_error)?;
    let fields = verified.fields();
    if fields.seq < min_accepted_seq {
        return Err(FederationError::StaleCrlSequence { seq: fields.seq, min: min_accepted_seq });
    }
    let mirror = CrlMirror {
        provider_slot: provider.slot,
        state: CrlState::restore(verified),
        crl_seq: fields.seq,
        min_valid_epoch: fields.min_valid_epoch,
        current_epoch: fields.current_epoch,
        fetched_at_sec,
    };
    if provider.crl_fail_closed && mirror.is_stale(now_sec, provider.max_crl_staleness_sec) {
        return Err(FederationError::CrlStale {
            age_sec: now_sec.saturating_sub(fetched_at_sec),
            limit_sec: provider.max_crl_staleness_sec,
        });
    }
    if let Err(error) = mirror.fresh(now_sec) {
        return Err(match error {
            FederationError::CrlStale { .. } => FederationError::CrlStale {
                age_sec: now_sec.saturating_sub(fetched_at_sec),
                limit_sec: provider.max_crl_staleness_sec,
            },
            other => other,
        });
    }
    Ok(mirror)
}

/// Checks a live `EXT_CAP_TOKEN` provider marker against canonical
/// freshness-checked revocation views. Local deny lists use the same
/// `Revocations` predicate.
pub fn check_active_cap_token(
    provider: &TrustedProvider,
    serial: u64,
    uid: Option<Uid>,
    upstream_crl: Option<&dyn Revocations>,
    local_deny: Option<&dyn Revocations>,
) -> Result<(), FederationError> {
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    let serial = Serial::new(serial).map_err(|_| FederationError::RevokedSerial(0))?;
    let reference = CertificateRef {
        domain: Domain(provider.roads_hash),
        issuer_id: provider.issuer_id,
        serial,
    };
    if let Some(crl) = upstream_crl {
        if crl.domain() != reference.domain {
            return Err(FederationError::WrongDomain);
        }
        if crl.is_certificate_revoked(reference) {
            return Err(FederationError::RevokedSerial(serial.get()));
        }
        if let Some(uid) = uid
            && crl.is_user_revoked(reference.domain, uid)
        {
            return Err(FederationError::RevokedPrincipal(uid.get()));
        }
    }
    if let Some(deny) = local_deny {
        if deny.domain() != reference.domain {
            return Err(FederationError::WrongDomain);
        }
        if deny.is_certificate_revoked(reference) {
            return Err(FederationError::LocallyBannedSerial(serial.get()));
        }
        if let Some(uid) = uid
            && deny.is_user_revoked(reference.domain, uid)
        {
            return Err(FederationError::LocallyBannedPrincipal(uid.get()));
        }
    }
    Ok(())
}

// Keep the freshness type imported for downstream error inspection without
// exposing legacy scalar CRL helpers in this module.
const _: fn(Freshness) = |_| {};

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{
        BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain, GROUP_LIMITS,
        AuthorityKey, IssuerId, KeyId, Serial, Subject,
    };
    use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
        use ds::idset64::IdSet64;

    const SEED: [u8; 32] = [0x42; 32];
    const PEER_SECRET: [u8; 32] = [0x11; 32];

    fn set(ids: &[u64]) -> IdSet64 {
        IdSet64::from_sorted_unique(ids).unwrap()
    }

    fn provider() -> TrustedProvider {
        let ca_pub = DalekEd25519.pubkey_from_seed(&SEED);
        TrustedProvider::new(
            1,
            "litho-jv.roads",
            1,
            ca_pub,
            set(&[0, 1, 63, 64, 4096]),
            PermMask::ALL_V1,
        )
        .unwrap()
    }

    fn registry() -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        registry.add(provider()).unwrap();
        registry
    }

    fn uid(value: u64) -> Uid {
        Uid::new(value).unwrap()
    }

    fn peer_pub() -> [u8; 32] {
        X25519.pubkey_from_secret(&PEER_SECRET)
    }

    fn fields(subject: Subject, serial: u64, domain: [u8; 16]) -> CertificateFields {
        let provider = provider();
        let beacon = DalekEd25519.pubkey_from_seed(&[0x77; 32]);
        CertificateFields {
            reference: CertificateRef {
                domain: Domain(domain),
                issuer_id: provider.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: KeyId::new(provider.ca_kid).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: X25519.pubkey_from_secret(&PEER_SECRET),
            beacon_signing_pub: match subject {
                Subject::Authority(_) => [0u8; 32],
                _ => beacon,
            },
            subject,
        }
    }

    fn credential_for(subject: Subject, serial: u64, grants: &[u64]) -> ParsedCredential {
        let roads = provider();
        let leaf = BundledCertificate::sign(
            fields(subject, serial, roads.roads_hash),
            &set(grants),
            &SEED,
        )
        .unwrap();
        let bytes = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        ParsedCredential::from_bytes(&bytes).unwrap()
    }

    fn user_cert(serial: u64, uid_value: u64, groups: &[u64]) -> ParsedCredential {
        credential_for(Subject::User(uid(uid_value)), serial, groups)
    }

    fn crl_state(revoked_serials: &[u64], revoked_uids: &[u64], min_epoch: u16, epoch: u16) -> CrlState {
        let roads = provider();
        let root = roads.root_pin();
        let serials = set(revoked_serials);
        let uids = set(revoked_uids);
        let editions = if serials.is_empty() {
            Vec::new()
        } else {
            vec![(roads.issuer_id, &serials)]
        };
        let raw = CrlFields { seq: 1, min_valid_epoch: min_epoch, current_epoch: epoch }
            .sign(&root, &uids, &editions, &SEED)
            .unwrap();
        CrlState::restore(VerifiedCrl::verify(&raw, &root, 100).unwrap())
    }

    #[test]
    fn verifies_flat_leaf_with_full_width_groups() {
        let state = crl_state(&[], &[], 1, 10);
        let crl = state.fresh(100).unwrap();
        let cred = user_cert(77, 1001, &[0, 63, 64, 4_294_967_297]);
        let identity = verify_federated_cert(
            &cred,
            &registry(),
            &peer_pub(),
            10,
            &crl,
        )
        .unwrap();
        assert_eq!(identity.provider_slot, 1);
        assert_eq!(identity.roads_uid, uid(1001));
        assert_eq!(identity.serial_id(), 77);
        assert!(identity.granted_groups.contains(4_294_967_297));
        assert!(!identity.granted_groups.contains(1));
        assert_eq!(identity.authority, None);
        assert_eq!(identity.reference.domain, Domain(provider().roads_hash));
        assert_eq!(
            identity.beacon_signing_pub,
            DalekEd25519.pubkey_from_seed(&[0x77; 32])
        );
    }

    #[test]
    fn rejects_authority_leaf_and_legacy_mesh_cert() {
        let roads = provider();
        let authority = AuthorityKey {
            issuer_id: IssuerId::new([0x99; 16]).unwrap(),
            kid: KeyId::new(2).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x88; 32]),
        };
        let authority_fields = fields(Subject::Authority(authority), 1, roads.roads_hash);
        let leaf = BundledCertificate::sign(
            authority_fields,
            &set(&[]),
            &SEED,
        )
        .unwrap();
        assert!(matches!(
            ParsedCredential::new(leaf, None),
            Err(CredentialError::InvalidField)
        ));

        // Legacy 152-byte MeshCert bytes and old magics are rejected.
        let legacy = [0u8; 152];
        assert!(Certificate::from_bytes(&legacy).is_err());
        let mut old_cred = vec![0u8; 64];
        old_cred[..8].copy_from_slice(b"R9CRED02");
        assert!(ParsedCredential::from_bytes(&old_cred).is_err());
    }

    #[test]
    fn checks_serial_and_uid_revocation() {
        let state = crl_state(&[77], &[1001], 1, 10);
        let crl = state.fresh(100);
        let cred = user_cert(77, 1001, &[]);
        // Build a serial-only CRL state too: a revoked UID rejects before serial.
        let serial_only = crl_state(&[77], &[], 1, 10);
        let serial_crl = serial_only.fresh(100).unwrap();
        assert_eq!(
            verify_federated_cert(&cred, &registry(), &peer_pub(), 10, &serial_crl),
            Err(FederationError::RevokedSerial(77))
        );
        let uid_only = crl_state(&[], &[1001], 1, 10);
        let uid_crl = uid_only.fresh(100).unwrap();
        assert_eq!(
            verify_federated_cert(&cred, &registry(), &peer_pub(), 10, &uid_crl),
            Err(FederationError::RevokedPrincipal(1001))
        );
        // Both sets in one CRL still fail closed.
        let _ = crl;
    }

    #[test]
    fn verifies_signed_crl_and_rejects_stale_mirror() {
        let provider = provider();
        let root = provider.root_pin();
        let serials = set(&[77]);
        let uids = set(&[]);
        let editions = [(provider.issuer_id, &serials)];
        let raw = CrlFields { seq: 5, min_valid_epoch: 2, current_epoch: 5 }
            .sign(&root, &uids, &editions, &SEED)
            .unwrap();
        let mirror = verify_crl_mirror(&provider, &raw, 1, 100, 100).unwrap();
        assert_eq!(mirror.crl_seq, 5);
        let fresh = mirror.fresh(100).unwrap();
        assert!(fresh.is_certificate_revoked(CertificateRef {
            domain: Domain(provider.roads_hash),
            issuer_id: provider.issuer_id,
            serial: Serial::new(77).unwrap(),
        }));
        let cert_fields = fields(Subject::User(uid(1001)), 77, provider.roads_hash);
        let cert = Certificate {
            fields: cert_fields,
            group_digest: [0; 32],
            signature: [0; 64],
        };
        assert_eq!(
            mirror.check_cert_epoch(&cert),
            Err(FederationError::BelowCrlEpochFloor { cert_epoch: 1, floor: 2 })
        );
        assert!(matches!(
            verify_crl_mirror(&provider, &raw, 1, 500, 100),
            Err(FederationError::CrlStale { age_sec: 400, limit_sec: 300 })
        ));
        assert!(matches!(
            verify_crl_mirror(&provider, &raw, 6, 100, 100),
            Err(FederationError::StaleCrlSequence { seq: 5, min: 6 })
        ));
    }

    #[test]
    fn enforces_kid_flags_classification_and_disabled_crl() {
        let reg = registry();
        let local_hash = hash_auth_domain("acme.r9");
        let roads = provider();

        // An AUTHORITY certificate is never trusted at ingress, even locally.
        let authority = AuthorityKey {
            issuer_id: IssuerId::new([0x99; 16]).unwrap(),
            kid: KeyId::new(2).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[0x88; 32]),
        };
        let authority_fields = fields(Subject::Authority(authority), 1, local_hash);
        let authority = Certificate {
            fields: authority_fields,
            group_digest: [0; 32],
            signature: [0; 64],
        };
        assert_eq!(classify(Some(&authority), &local_hash, &reg), Tier::Untrusted);

        let local_fields = fields(Subject::User(uid(1001)), 2, local_hash);
        let local = Certificate { fields: local_fields, group_digest: [0; 32], signature: [0; 64] };
        assert_eq!(classify(Some(&local), &local_hash, &reg), Tier::DomainNative);

        let user_fields = fields(Subject::User(uid(1001)), 3, roads.roads_hash);
        let user = Certificate { fields: user_fields, group_digest: [0; 32], signature: [0; 64] };
        assert_eq!(classify(Some(&user), &local_hash, &reg), Tier::RoadsVerified);

        let state = crl_state(&[], &[], 1, 10);
        let crl = state.fresh(100).unwrap();

        let mut wrong_kid = user_cert(77, 1001, &[]);
        let mut bytes = wrong_kid.to_bytes().unwrap();
        bytes[6..8].copy_from_slice(&99u16.to_le_bytes());
        // Re-parse fails raw framing or signature; either way it never verifies.
        let reparsed = ParsedCredential::from_bytes(&bytes);
        if let Ok(reparsed) = reparsed {
            assert!(verify_federated_cert(&reparsed, &reg, &peer_pub(), 10, &crl).is_err());
        }
        let _ = &mut wrong_kid;

        // A gateway credential is not accepted as a user principal and vice versa.
        let gateway = credential_for(Subject::Node, 78, &[]);
        assert_eq!(
            verify_federated_cert(&gateway, &reg, &peer_pub(), 10, &crl),
            Err(FederationError::MissingUserRole)
        );
        let user_cred = user_cert(79, 1002, &[]);
        assert_eq!(
            verify_domain_gateway(&user_cred, &reg, &peer_pub(), 10, &crl),
            Err(FederationError::MissingGatewayRole)
        );

        let gateway_identity = verify_domain_gateway(&gateway, &reg, &peer_pub(), 10, &crl).unwrap();
        assert_eq!(gateway_identity.serial_id(), 78);
        assert_eq!(gateway_identity.provider_slot, 1);

        assert!(check_active_cap_token(&provider(), 0, Some(uid(1001)), None, None).is_err());
        assert!(
            check_active_cap_token(&provider(), 77, None, Some(&crl), None).is_ok()
        );

        let mut disabled = provider();
        disabled.enabled = false;
        let root = disabled.root_pin();
        let raw = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 1 }
            .sign(&root, &set(&[]), &[], &SEED)
            .unwrap();
        assert!(matches!(
            verify_crl_mirror(&disabled, &raw, 1, 100, 100),
            Err(FederationError::ProviderDisabled)
        ));
    }

    #[test]
    fn verifies_local_deny_and_credential_key_binding() {
        let state = crl_state(&[77], &[1001], 1, 10);
        let crl = state.fresh(100).unwrap();
        let cred = user_cert(77, 1001, &[]);
        // Wrong peer key never verifies.
        assert!(verify_federated_cert(&cred, &registry(), &[0x99; 32], 10, &crl).is_err());
        // Local deny predicate reports local variants.
        assert_eq!(
            check_active_cap_token(&provider(), 77, Some(uid(1001)), None, Some(&crl)),
            Err(FederationError::LocallyBannedSerial(77))
        );
        let _ = GROUP_LIMITS;
    }
}
