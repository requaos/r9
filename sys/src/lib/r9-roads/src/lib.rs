//! `r9-roads` — the domain-side `roads` federation verifier.
//!
//! It owns the pieces a participating domain needs before RBAC runs: a
//! trusted-provider registry, strict federated `MeshCert` verification (flat
//! leaves only, no `AUTHORITY` bit), dual upstream/local revocation checks,
//! Tier 0/1/2 policy, and the bridge into `r9-rbac` claim-to-role resolution.

#![forbid(unsafe_code)]

use std::fmt;

use crypto::cert::{
    CERT_SIGN_DOMAIN, CertFlags, Ed25519Verifier, MESH_CERT_VERSION, MeshCert, RoaringSet,
    SignedCrlHeader,
};
use r9_rbac::{
    ANON_UID, DecodedPolicy, PermMask, ResolvedPrincipalCtx, derive_federated_local_uid,
};

/// The anonymous Tier-0 permission ceiling. `LEASE_READ` is absent: Tier 0
/// uses zero-RAM `StatelessCap` reads, not `QTLEASED` page caches.
pub const ANON_ALLOWED_PERMS: PermMask = PermMask(0x0001 | 0x0002 | 0x0040 | 0x0800);

/// A trusted `roads` provider as configured by a local domain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrustedProvider {
    pub slot: u16,
    pub roads_domain: String,
    pub roads_hash: [u8; 16],
    pub ca_kid: u16,
    pub ca_pub: [u8; 32],
    pub allowed_groups64_ceiling: u64,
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
        allowed_groups64_ceiling: u64,
        allowed_perm_ceiling: PermMask,
    ) -> Result<Self, FederationError> {
        if slot == 0 || slot == u16::MAX {
            return Err(FederationError::InvalidProviderSlot(slot));
        }
        if ca_pub == [0u8; 32] {
            return Err(FederationError::InvalidProviderKey);
        }
        if allowed_perm_ceiling.has_reserved_bits() {
            return Err(FederationError::InvalidProviderCeiling);
        }
        let roads_domain = roads_domain.into();
        let roads_hash = crypto::cert::hash_auth_domain(&roads_domain);
        Ok(Self {
            slot,
            roads_domain,
            roads_hash,
            ca_kid,
            ca_pub,
            allowed_groups64_ceiling,
            allowed_perm_ceiling,
            enabled: true,
            crl_fail_closed: true,
            max_crl_staleness_sec: 300,
        })
    }
}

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
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FederatedIdentity {
    pub provider_slot: u16,
    pub roads_uid: u32,
    pub mapped_local_uid: u32,
    pub claims_mask: u64,
    pub effective_claims_mask: u64,
    pub serial_id: u32,
    pub node_id: [u8; 16],
}

impl FederatedIdentity {
    /// Resolves this identity through the local RBAC policy, including its
    /// provider ceiling and claim-to-role map.
    pub fn resolve_ctx(&self, policy: &DecodedPolicy) -> Option<ResolvedPrincipalCtx> {
        policy.resolve_principal(self.provider_slot, self.roads_uid, self.effective_claims_mask)
    }

    /// Evaluates one local scope through the RBAC policy.
    pub fn effective_perm(&self, policy: &DecodedPolicy, scope_id: u16) -> Option<PermMask> {
        let ctx = self.resolve_ctx(policy)?;
        let index = r9_rbac::PolicyScopeIndex::new(policy);
        Some(ctx.evaluate_scope(&index, scope_id))
    }
}

/// A verified `roads` gateway (Tier-1 node credential, no principal).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayIdentity {
    pub provider_slot: u16,
    pub serial_id: u32,
    pub node_id: [u8; 16],
    pub static_x25519_pub: [u8; 32],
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

/// Classifies an authenticated certificate without granting permissions.
pub fn classify(
    cert: Option<&MeshCert>,
    local_domain_hash: &[u8; 16],
    registry: &ProviderRegistry,
) -> Tier {
    let Some(cert) = cert else {
        return Tier::Anonymous;
    };
    if cert.is_empty() {
        return Tier::Anonymous;
    }
    if cert.version != MESH_CERT_VERSION {
        return Tier::Untrusted;
    }
    if &cert.domain_hash == local_domain_hash {
        return Tier::DomainNative;
    }
    if cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Tier::Untrusted;
    }
    if registry.by_hash(&cert.domain_hash).is_some_and(|p| p.enabled) {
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
    InvalidProviderCeiling,
    DuplicateProviderSlot(u16),
    DuplicateProviderHash,
    UnknownProvider,
    ProviderDisabled,
    WrongDomain,
    AuthorityFlagForbidden,
    BadCertVersion,
    MissingUserRole,
    MissingGatewayRole,
    InvalidPrincipalUid,
    NotYetValid { current: u16, valid_from: u16 },
    Expired { current: u16, expires: u16 },
    NodeIdMismatch,
    SignatureInvalid,
    RevokedSerial(u32),
    RevokedPrincipal(u32),
    LocallyBannedSerial(u32),
    LocallyBannedPrincipal(u32),
    BelowCrlEpochFloor { cert_epoch: u16, floor: u16 },
    CrlStale { age_sec: u64, limit_sec: u32 },
    CrlMalformed,
    UnsupportedTier,
}

impl fmt::Display for FederationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProviderSlot(slot) => write!(f, "invalid roads provider slot {slot}"),
            Self::InvalidProviderKey => write!(f, "roads provider key must not be all-zero"),
            Self::InvalidProviderCeiling => {
                write!(f, "roads provider permission ceiling has reserved bits")
            }
            Self::DuplicateProviderSlot(slot) => write!(f, "duplicate roads provider slot {slot}"),
            Self::DuplicateProviderHash => write!(f, "duplicate roads provider domain hash"),
            Self::UnknownProvider => write!(f, "untrusted roads provider"),
            Self::ProviderDisabled => write!(f, "roads provider is disabled"),
            Self::WrongDomain => write!(f, "certificate domain does not match the provider"),
            Self::AuthorityFlagForbidden => {
                write!(f, "roads credentials must not assert CertFlags::AUTHORITY")
            }
            Self::BadCertVersion => write!(f, "unsupported MeshCert version"),
            Self::MissingUserRole => write!(f, "federated user certificate lacks NODE|USER"),
            Self::MissingGatewayRole => write!(f, "gateway certificate is not NODE-only"),
            Self::InvalidPrincipalUid => write!(f, "invalid roads principal UID"),
            Self::NotYetValid { current, valid_from } => {
                write!(f, "certificate not valid until epoch {valid_from} (now {current})")
            }
            Self::Expired { current, expires } => {
                write!(f, "certificate expired at epoch {expires} (now {current})")
            }
            Self::NodeIdMismatch => write!(f, "certificate NodeId does not bind its X25519 key"),
            Self::SignatureInvalid => write!(f, "federated certificate signature is invalid"),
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
            Self::UnsupportedTier => write!(f, "operation is not permitted at this tier"),
        }
    }
}

impl std::error::Error for FederationError {}

/// Verifies a Tier-1 user certificate and returns its local identity.
pub fn verify_federated_cert<V: Ed25519Verifier>(
    verifier: &V,
    cert: &MeshCert,
    registry: &ProviderRegistry,
    current_epoch: u16,
    upstream_crl: Option<&RoaringSet>,
    local_deny: Option<&RoaringSet>,
) -> Result<FederatedIdentity, FederationError> {
    let provider = registry.by_hash(&cert.domain_hash).ok_or(FederationError::UnknownProvider)?;
    let (serial, uid, claims, node_id) =
        verify_common(verifier, cert, provider, current_epoch, upstream_crl, local_deny)?;
    let required = CertFlags::NODE | CertFlags::USER;
    if cert.cert_flags != required {
        return Err(FederationError::MissingUserRole);
    }
    if uid == 0 || uid == ANON_UID {
        return Err(FederationError::InvalidPrincipalUid);
    }
    let mapped_local_uid = derive_federated_local_uid(&provider.roads_hash, provider.slot, uid);
    Ok(FederatedIdentity {
        provider_slot: provider.slot,
        roads_uid: uid,
        mapped_local_uid,
        claims_mask: claims,
        effective_claims_mask: claims & provider.allowed_groups64_ceiling,
        serial_id: serial,
        node_id,
    })
}

/// Verifies a `roads`-issued domain gateway certificate (`CertFlags::NODE`).
pub fn verify_domain_gateway<V: Ed25519Verifier>(
    verifier: &V,
    cert: &MeshCert,
    registry: &ProviderRegistry,
    current_epoch: u16,
    upstream_crl: Option<&RoaringSet>,
    local_deny: Option<&RoaringSet>,
) -> Result<GatewayIdentity, FederationError> {
    let provider = registry.by_hash(&cert.domain_hash).ok_or(FederationError::UnknownProvider)?;
    let (serial, uid, _, node_id) =
        verify_common(verifier, cert, provider, current_epoch, upstream_crl, local_deny)?;
    if cert.cert_flags & !CertFlags::AUTHORITY != CertFlags::NODE {
        return Err(FederationError::MissingGatewayRole);
    }
    if uid != 0 {
        return Err(FederationError::InvalidPrincipalUid);
    }
    Ok(GatewayIdentity {
        provider_slot: provider.slot,
        serial_id: serial,
        node_id,
        static_x25519_pub: cert.static_x25519_pub,
    })
}

fn verify_common<V: Ed25519Verifier>(
    verifier: &V,
    cert: &MeshCert,
    provider: &TrustedProvider,
    current_epoch: u16,
    upstream_crl: Option<&RoaringSet>,
    local_deny: Option<&RoaringSet>,
) -> Result<(u32, u32, u64, [u8; 16]), FederationError> {
    if cert.cert_flags & CertFlags::AUTHORITY != 0 {
        return Err(FederationError::AuthorityFlagForbidden);
    }
    if cert.version != MESH_CERT_VERSION {
        return Err(FederationError::BadCertVersion);
    }
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    if cert.domain_hash != provider.roads_hash {
        return Err(FederationError::WrongDomain);
    }
    if cert.issuer_key_id() != provider.ca_kid {
        return Err(FederationError::SignatureInvalid);
    }
    if current_epoch < cert.valid_from_epoch() {
        return Err(FederationError::NotYetValid {
            current: current_epoch,
            valid_from: cert.valid_from_epoch(),
        });
    }
    if current_epoch > cert.expires_epoch() {
        return Err(FederationError::Expired {
            current: current_epoch,
            expires: cert.expires_epoch(),
        });
    }
    if cert.static_x25519_pub == [0u8; 32]
        || cert.node_id != crypto::noise_ik::node_id_from_pubkey(&cert.static_x25519_pub)
    {
        return Err(FederationError::NodeIdMismatch);
    }
    if !verifier.verify_strict(
        &provider.ca_pub,
        CERT_SIGN_DOMAIN,
        &cert.tbs_bytes(),
        &cert.signature,
    ) {
        return Err(FederationError::SignatureInvalid);
    }

    let serial = cert.serial_id();
    if serial == 0 {
        return Err(FederationError::RevokedSerial(0));
    }
    let uid = cert.principal_uid();
    if let Some(crl) = upstream_crl {
        if crl.contains(serial) {
            return Err(FederationError::RevokedSerial(serial));
        }
        if uid != 0 && crl.contains(uid) {
            return Err(FederationError::RevokedPrincipal(uid));
        }
    }
    if let Some(deny) = local_deny {
        if deny.contains(serial) {
            return Err(FederationError::LocallyBannedSerial(serial));
        }
        if uid != 0 && deny.contains(uid) {
            return Err(FederationError::LocallyBannedPrincipal(uid));
        }
    }
    Ok((serial, uid, cert.groups_mask(), cert.node_id))
}

/// A verified CRL mirror for one trusted provider.
#[derive(Clone, Debug)]
pub struct CrlMirror {
    pub provider_slot: u16,
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub serials: RoaringSet,
    pub uids: RoaringSet,
    pub fetched_at_sec: u64,
}

impl CrlMirror {
    pub fn contains_serial(&self, serial: u32) -> bool {
        self.serials.contains(serial)
    }

    pub fn contains_uid(&self, uid: u32) -> bool {
        self.uids.contains(uid)
    }

    pub fn is_stale(&self, now_sec: u64, max_staleness_sec: u32) -> bool {
        max_staleness_sec != 0
            && now_sec.saturating_sub(self.fetched_at_sec) > max_staleness_sec as u64
    }

    /// Enforces the CRL's emergency epoch floor against a certificate's
    /// `valid_from` epoch.
    pub fn check_cert_epoch(&self, cert: &MeshCert) -> Result<(), FederationError> {
        if cert.valid_from_epoch() < self.min_valid_epoch {
            return Err(FederationError::BelowCrlEpochFloor {
                cert_epoch: cert.valid_from_epoch(),
                floor: self.min_valid_epoch,
            });
        }
        Ok(())
    }

    pub fn check_active(&self, serial: u32, uid: u32) -> Result<(), FederationError> {
        if self.serials.contains(serial) {
            return Err(FederationError::RevokedSerial(serial));
        }
        if uid != 0 && self.uids.contains(uid) {
            return Err(FederationError::RevokedPrincipal(uid));
        }
        Ok(())
    }
}

/// Decodes, signature-checks and staleness-checks a provider CRL mirror.
pub fn verify_crl_mirror<V: Ed25519Verifier>(
    verifier: &V,
    provider: &TrustedProvider,
    raw: &[u8],
    min_accepted_seq: u64,
    now_sec: u64,
    fetched_at_sec: u64,
) -> Result<CrlMirror, FederationError> {
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    let (header, serials_raw, uids_raw) = SignedCrlHeader::decode_and_verify(
        verifier,
        raw,
        &provider.roads_hash,
        min_accepted_seq,
        |kid| (kid == provider.ca_kid).then_some(provider.ca_pub),
    )
    .map_err(|_| FederationError::CrlMalformed)?;
    let serials = RoaringSet::from_bytes(serials_raw).map_err(|_| FederationError::CrlMalformed)?;
    let uids = RoaringSet::from_bytes(uids_raw).map_err(|_| FederationError::CrlMalformed)?;
    let mirror = CrlMirror {
        provider_slot: provider.slot,
        crl_seq: header.crl_seq(),
        min_valid_epoch: header.min_valid_epoch(),
        serials,
        uids,
        fetched_at_sec,
    };
    if provider.crl_fail_closed && mirror.is_stale(now_sec, provider.max_crl_staleness_sec) {
        return Err(FederationError::CrlStale {
            age_sec: now_sec.saturating_sub(fetched_at_sec),
            limit_sec: provider.max_crl_staleness_sec,
        });
    }
    Ok(mirror)
}

/// Checks a live `EXT_CAP_TOKEN` provider marker against the same dual bitmaps.
pub fn check_active_cap_token(
    provider: &TrustedProvider,
    serial: u32,
    uid: u32,
    upstream_crl: Option<&RoaringSet>,
    local_deny: Option<&RoaringSet>,
) -> Result<(), FederationError> {
    if !provider.enabled {
        return Err(FederationError::ProviderDisabled);
    }
    if serial == 0 {
        return Err(FederationError::RevokedSerial(0));
    }
    if uid == ANON_UID {
        return Err(FederationError::InvalidPrincipalUid);
    }
    if let Some(crl) = upstream_crl {
        if crl.contains(serial) {
            return Err(FederationError::RevokedSerial(serial));
        }
        if uid != 0 && crl.contains(uid) {
            return Err(FederationError::RevokedPrincipal(uid));
        }
    }
    if let Some(deny) = local_deny {
        if deny.contains(serial) {
            return Err(FederationError::LocallyBannedSerial(serial));
        }
        if uid != 0 && deny.contains(uid) {
            return Err(FederationError::LocallyBannedPrincipal(uid));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{DalekEd25519, Ed25519Signer};
    use crypto::noise_ik::Dh25519;

    fn provider() -> TrustedProvider {
        let seed = [0x42u8; 32];
        let ca_pub = DalekEd25519.pubkey_from_seed(&seed);
        TrustedProvider::new(
            1,
            "litho-jv.roads",
            1,
            ca_pub,
            0x0000_0000_0000_3000,
            PermMask::ALL_V1,
        )
        .unwrap()
    }

    fn registry() -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        registry.add(provider()).unwrap();
        registry
    }

    fn user_cert(seed: &[u8; 32], uid: u32, claims: u64) -> MeshCert {
        let pubkey = crypto::noise_ik::X25519.pubkey_from_secret(seed);
        let roads = provider();
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = CertFlags::NODE | CertFlags::USER;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = 77u32.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = claims.to_le_bytes();
        cert.domain_hash = roads.roads_hash;
        cert.node_id = crypto::noise_ik::node_id_from_pubkey(&pubkey);
        cert.static_x25519_pub = pubkey;
        cert.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
        cert
    }

    #[test]
    fn verifies_flat_leaf_and_partitions_the_uid() {
        let identity = verify_federated_cert(
            &DalekEd25519,
            &user_cert(&[0x11u8; 32], 1001, 0x0000_0000_0000_7000),
            &registry(),
            10,
            None,
            None,
        )
        .unwrap();
        assert_eq!(identity.provider_slot, 1);
        assert_ne!(identity.mapped_local_uid & r9_rbac::FEDERATED_UID_HIGH_BIT, 0);
        assert_eq!(identity.effective_claims_mask, 0x0000_0000_0000_3000);
    }

    #[test]
    fn rejects_authority_flag_even_with_a_valid_signature() {
        let mut cert = user_cert(&[0x11u8; 32], 1001, 0);
        cert.cert_flags |= CertFlags::AUTHORITY;
        cert.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
        assert_eq!(
            verify_federated_cert(&DalekEd25519, &cert, &registry(), 10, None, None),
            Err(FederationError::AuthorityFlagForbidden)
        );
    }

    #[test]
    fn checks_upstream_crl_and_local_deny() {
        let cert = user_cert(&[0x11u8; 32], 1001, 0);
        let revoked = RoaringSet::from_values([77]);
        assert_eq!(
            verify_federated_cert(&DalekEd25519, &cert, &registry(), 10, Some(&revoked), None),
            Err(FederationError::RevokedSerial(77))
        );
        let denied = RoaringSet::from_values([1001]);
        assert_eq!(
            verify_federated_cert(&DalekEd25519, &cert, &registry(), 10, None, Some(&denied)),
            Err(FederationError::LocallyBannedPrincipal(1001))
        );
    }

    #[test]
    fn verifies_signed_crl_and_rejects_stale_mirror() {
        let provider = provider();
        let serials = RoaringSet::from_values([77]).to_bytes();
        let uids = RoaringSet::new().to_bytes();
        let header = SignedCrlHeader::sign(
            &DalekEd25519,
            &[0x42u8; 32],
            1,
            5,
            2,
            &provider.roads_hash,
            &serials,
            &uids,
        );
        let mut raw = Vec::new();
        raw.extend_from_slice(&header.to_bytes());
        raw.extend_from_slice(&serials);
        raw.extend_from_slice(&uids);
        let mirror = verify_crl_mirror(&DalekEd25519, &provider, &raw, 1, 100, 100).unwrap();
        assert!(mirror.contains_serial(77));
        assert_eq!(mirror.crl_seq, 5);
        assert_eq!(
            mirror.check_cert_epoch(&user_cert(&[0x11u8; 32], 1001, 0)),
            Err(FederationError::BelowCrlEpochFloor { cert_epoch: 1, floor: 2 })
        );
        assert!(matches!(
            verify_crl_mirror(&DalekEd25519, &provider, &raw, 1, 500, 100),
            Err(FederationError::CrlStale { age_sec: 400, limit_sec: 300 })
        ));
    }

    #[test]
    fn enforces_kid_serial_flags_version_classification_and_disabled_crl() {
        let reg = registry();
        let local_hash = crypto::cert::hash_auth_domain("acme.r9");

        // Non-empty cert with version 0 or version 2 must classify as Untrusted, never Anonymous/DomainNative.
        let mut bad_v0 = MeshCert::empty();
        bad_v0.cert_flags = CertFlags::NODE;
        bad_v0.domain_hash = local_hash;
        assert_eq!(classify(Some(&bad_v0), &local_hash, &reg), Tier::Untrusted);

        let mut bad_v2 = user_cert(&[0x11u8; 32], 1001, 0);
        bad_v2.version = 2;
        bad_v2.domain_hash = local_hash;
        assert_eq!(classify(Some(&bad_v2), &local_hash, &reg), Tier::Untrusted);

        // Wrong issuer_key_id signed with the same key must fail closed.
        let mut wrong_kid = user_cert(&[0x11u8; 32], 1001, 0);
        wrong_kid.issuer_key_id_le = 99u16.to_le_bytes();
        wrong_kid.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
        assert!(verify_federated_cert(&DalekEd25519, &wrong_kid, &reg, 10, None, None).is_err());

        // Reserved cert_flags bits on a federated user cert must fail closed.
        let mut reserved_flags = user_cert(&[0x11u8; 32], 1001, 0);
        reserved_flags.cert_flags |= 0x80;
        reserved_flags.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
        assert!(
            verify_federated_cert(&DalekEd25519, &reserved_flags, &reg, 10, None, None).is_err()
        );

        // Zero serial_id must fail closed on both cert verification and active cap token check.
        let mut zero_serial = user_cert(&[0x11u8; 32], 1001, 0);
        zero_serial.serial_id_le = 0u32.to_le_bytes();
        zero_serial.sign_in_place(&DalekEd25519, &[0x42u8; 32]);
        assert!(verify_federated_cert(&DalekEd25519, &zero_serial, &reg, 10, None, None).is_err());
        assert!(check_active_cap_token(&provider(), 0, 1001, None, None).is_err());
        assert!(check_active_cap_token(&provider(), 77, ANON_UID, None, None).is_err());

        // Disabled provider must also reject verify_crl_mirror.
        let mut disabled = provider();
        disabled.enabled = false;
        let serials = RoaringSet::new().to_bytes();
        let uids = RoaringSet::new().to_bytes();
        let header = SignedCrlHeader::sign(
            &DalekEd25519,
            &[0x42u8; 32],
            1,
            1,
            1,
            &disabled.roads_hash,
            &serials,
            &uids,
        );
        let mut raw = header.to_bytes().to_vec();
        raw.extend_from_slice(&serials);
        raw.extend_from_slice(&uids);
        assert!(matches!(
            verify_crl_mirror(&DalekEd25519, &disabled, &raw, 1, 100, 100),
            Err(FederationError::ProviderDisabled)
        ));
    }
}
