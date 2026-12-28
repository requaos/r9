//! Membership view of a signed canonical `R9RBAC\0\0` policy.
//!
//! [`GroupPolicy::verify`] authenticates the serving domain's policy through the
//! unified decoder and requires exact agreement with its verified `R9US`
//! directory. [`GroupPolicy::resolve`] requires the origin's verified
//! credential, explicit mapping, provider ceiling, projected allowlist, and
//! full-width projections. Re-evaluate after policy changes and recheck both
//! certificate references against current revocation state.

use core::marker::PhantomData;

use crypto::key::DalekEd25519;
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{
    CertificateRef, Domain, GROUP_LIMITS, Gid, Principal, Uid, VerifiedCredential,
};
use ds::idset64::{self, IdSet64, Limits};

use crate::{DecodedPolicy, RbacError};

pub mod writer;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unsupported,
    UntrustedPolicy,
    StalePolicy,
    Bounds,
    Limit,
    Allocation,
    InvalidRecord,
    InvalidDirectory,
    Collision,
    Set(idset64::Error),
    NotUser,
    ProviderDenied,
    Unmapped,
}

impl From<idset64::Error> for Error {
    fn from(error: idset64::Error) -> Self {
        Self::Set(error)
    }
}

/// Caller-selected cumulative admission limits. Repeated references count each time.
#[derive(Clone, Copy, Debug)]
pub struct PolicyLimits {
    pub image_bytes: usize,
    pub referenced_bytes: usize,
    pub sets: Limits,
}

fn map_rbac_error(error: RbacError) -> Error {
    match error {
        RbacError::TruncatedHeader | RbacError::SectionOutOfBounds => Error::Bounds,
        RbacError::BadMagicOrVersion => Error::Unsupported,
        RbacError::ReservedBitsSet | RbacError::InvalidRecord | RbacError::InvalidQuotaRecord => {
            Error::InvalidRecord
        }
        RbacError::DomainHashMismatch
        | RbacError::IssuerMismatch
        | RbacError::InvalidSignature
        | RbacError::BodyDigestMismatch => Error::UntrustedPolicy,
        RbacError::StalePolicySequence | RbacError::StalePolicyEpoch => Error::StalePolicy,
        RbacError::InvalidDirectory => Error::InvalidDirectory,
        RbacError::Collision => Error::Collision,
        RbacError::Limit => Error::Limit,
        RbacError::Allocation => Error::Allocation,
        RbacError::Set(error) => Error::Set(error),
        RbacError::UntrustedOrDisabledProvider => Error::ProviderDenied,
    }
}

/// Compiler helper: canonical unsigned decimal GID token or exact directory
/// group label. A user row named `import` never resolves as a group.
pub fn resolve_group_token(directory: &VerifiedDirectory<'_>, token: &str) -> Result<Gid, Error> {
    if let Ok(gid) = token.parse::<Gid>() {
        return Ok(gid);
    }
    directory
        .groups()
        .iter()
        .find_map(|(gid, name)| (*name == token).then_some(*gid))
        .ok_or(Error::Unmapped)
}

/// Verified membership view backed by the unified decoded policy.
pub struct GroupPolicy<'a> {
    inner: DecodedPolicy,
    _bytes: PhantomData<&'a [u8]>,
}

impl<'a> GroupPolicy<'a> {
    /// Require the same serving root as the verified directory, current epoch,
    /// durable policy sequence floor and bounded image.
    pub fn verify(
        image: &'a [u8],
        directory: &VerifiedDirectory<'_>,
        epoch: u16,
        min_sequence: u64,
        limits: PolicyLimits,
    ) -> Result<Self, Error> {
        let pin = *directory.root();
        let config = crate::codec::LimitsConfig::with_policy_limits(limits);
        let inner = crate::codec::decode_with_limits(
            &DalekEd25519,
            image,
            &pin.domain.0,
            min_sequence,
            Some(epoch),
            &pin,
            directory,
            config,
        )
        .map_err(map_rbac_error)?;
        Ok(Self { inner, _bytes: PhantomData })
    }

    pub fn decoded(&self) -> &DecodedPolicy {
        &self.inner
    }

    pub fn domain(&self) -> Domain {
        self.inner.domain()
    }

    pub fn sequence(&self) -> u64 {
        self.inner.sequence()
    }

    pub fn group_id(&self, domain: Domain, name: &str) -> Option<Gid> {
        self.inner.group_id(domain, name)
    }

    pub fn resolve_group_token(&self, token: &str) -> Result<Gid, Error> {
        if let Ok(gid) = token.parse::<Gid>() {
            return Ok(gid);
        }
        self.inner
            .directory
            .group_labels
            .iter()
            .find_map(|(gid, name)| (name == token).then_some(*gid))
            .ok_or(Error::Unmapped)
    }

    /// The Roads slot must match the credential domain, including for local slot 0.
    /// Both the provider ceiling and principal's projected allowlist use serving GIDs.
    pub fn resolve(
        &self,
        slot: u16,
        credential: &VerifiedCredential<'_>,
    ) -> Result<EffectiveGroups<'_>, Error> {
        let Principal::User(origin, uid) = credential.principal() else {
            return Err(Error::NotUser);
        };
        let (mapped_uid, groups) = self
            .inner
            .resolve_user_groups(slot, origin, uid, credential.granted_groups())?;
        if groups.encoded_len()? > GROUP_LIMITS.bytes {
            return Err(Error::Limit);
        }
        Ok(EffectiveGroups {
            policy: self,
            origin_domain: origin,
            uid,
            mapped_uid,
            slot,
            leaf: credential.leaf().fields.reference,
            authority: credential.authority().map(|c| c.fields.reference),
            groups,
        })
    }
}

/// Immutable decision bound to the exact signed directory that produced it.
pub struct EffectiveGroups<'a> {
    policy: &'a GroupPolicy<'a>,
    origin_domain: Domain,
    uid: Uid,
    mapped_uid: Uid,
    slot: u16,
    leaf: CertificateRef,
    authority: Option<CertificateRef>,
    groups: IdSet64,
}

impl EffectiveGroups<'_> {
    pub fn origin(&self) -> Principal {
        Principal::User(self.origin_domain, self.uid)
    }

    pub fn mapped(&self) -> Principal {
        Principal::User(self.policy.domain(), self.mapped_uid)
    }

    pub fn user_name(&self) -> &str {
        self.policy.inner.user_name(self.mapped_uid).unwrap_or("")
    }

    pub fn provider_slot(&self) -> u16 {
        self.slot
    }

    pub fn certificates(&self) -> (CertificateRef, Option<CertificateRef>) {
        (self.leaf, self.authority)
    }

    pub fn policy_sequence(&self) -> u64 {
        self.policy.sequence()
    }

    pub fn effective(&self) -> (Domain, &IdSet64) {
        (self.policy.domain(), &self.groups)
    }

    pub fn contains(&self, domain: Domain, gid: Gid) -> bool {
        self.policy.domain() == domain && self.groups.contains(gid.0)
    }

    pub fn allows_named(&self, domain: Domain, name: &str) -> bool {
        self.policy.group_id(domain, name).is_some_and(|gid| self.contains(domain, gid))
    }

    pub fn allows_import(&self, serving: Domain) -> bool {
        self.allows_named(serving, "import")
    }
}
