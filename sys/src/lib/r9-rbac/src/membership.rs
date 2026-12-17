//! IS-3 membership view of a signed R9RBAC02 policy. No role or scope grants.
//!
//! [`GroupPolicy::verify`] authenticates the serving domain's policy and requires
//! agreement with its verified R9US v2 directory. [`GroupPolicy::resolve`] requires the
//! origin's verified credential, including its delegated ceiling and revocation checks.
//! Re-evaluate after policy changes and recheck both origin certificate references
//! against current revocation state. This snapshot is not a portable capability.
//!
//! **Provisional directory layout:** IDENTITY-WIRE §7 does not yet assign bytes for
//! names and projections. This profile starts the signed arena with `R9GROUP1`,
//! group and projection counts (two LE u32), directory sequence (LE u64) and
//! BLAKE3 body digest (32 bytes), then one user name per principal in
//! table order, groups `(gid:u64, name)` ordered by GID and foreign projections
//! `(slot:u16, origin_gid:u64, serving_gid:u64)` ordered by `(slot, origin_gid)`.
//! Names are u8 byte length + Plan 9 name bytes. All arena offsets are absolute
//! within the arena and must follow this prefix. [`writer`] builds membership-only
//! images. Publication and role/scope evaluation remain IS-4 work.

use alloc::vec::Vec;
use crypto::identity::{
    CertificateRef, Domain, GROUP_LIMITS, Gid, Principal, Uid, VerifiedCredential,
};
use ds::idset64::{self, IdSet64, Limits};

mod wire;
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

struct Provider {
    slot: u16,
    origin: Domain,
    enabled: bool,
    ceiling: IdSet64,
}

struct Mapping<'a> {
    slot: u16,
    uid: Uid,
    mapped_uid: Uid,
    name: &'a str,
    projected: IdSet64,
}

struct Projection {
    slot: u16,
    origin: Gid,
    serving: Gid,
}

pub struct GroupPolicy<'a> {
    domain: Domain,
    sequence: u64,
    providers: Vec<Provider>,
    mappings: Vec<Mapping<'a>>,
    labels: Vec<(&'a str, Gid)>,
    projections: Vec<Projection>,
}

impl GroupPolicy<'_> {
    pub fn domain(&self) -> Domain {
        self.domain
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn group_id(&self, domain: Domain, name: &str) -> Option<Gid> {
        if domain != self.domain {
            return None;
        }
        let i = self.labels.binary_search_by(|row| row.0.cmp(name)).ok()?;
        Some(self.labels[i].1)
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
        let provider = provider(&self.providers, slot)?;
        if !provider.enabled || provider.origin != origin {
            return Err(Error::ProviderDenied);
        }
        let i = self
            .mappings
            .binary_search_by_key(&(slot, uid), |m| (m.slot, m.uid))
            .map_err(|_| Error::Unmapped)?;
        let mapping = &self.mappings[i];
        let allowed = mapping.projected.intersection(&provider.ceiling);
        let groups = if origin == self.domain {
            credential.granted_groups().intersection(&allowed)
        } else {
            let start = self.projections.partition_point(|p| p.slot < slot);
            let mut ids = Vec::new();
            for p in self.projections[start..].iter().take_while(|p| p.slot == slot) {
                if credential.grants_group(origin, p.origin) && allowed.contains(p.serving.0) {
                    ids.try_reserve(1).map_err(|_| Error::Allocation)?;
                    ids.push(p.serving.0);
                }
            }
            ids.sort_unstable();
            ids.dedup();
            IdSet64::from_sorted_unique(&ids)?
        };
        // A subset cannot add buckets or containers, but can fragment runs.
        if groups.encoded_len()? > GROUP_LIMITS.bytes {
            return Err(Error::Limit);
        }
        Ok(EffectiveGroups {
            policy: self,
            mapping,
            leaf: credential.leaf().fields.reference,
            authority: credential.authority().map(|c| c.fields.reference),
            groups,
        })
    }
}

fn provider(providers: &[Provider], slot: u16) -> Result<&Provider, Error> {
    let i = providers.binary_search_by_key(&slot, |p| p.slot).map_err(|_| Error::ProviderDenied)?;
    Ok(&providers[i])
}

/// Immutable decision bound to the exact signed directory that produced it.
pub struct EffectiveGroups<'a> {
    policy: &'a GroupPolicy<'a>,
    mapping: &'a Mapping<'a>,
    leaf: CertificateRef,
    authority: Option<CertificateRef>,
    groups: IdSet64,
}

impl EffectiveGroups<'_> {
    pub fn origin(&self) -> Principal {
        Principal::User(self.leaf.domain, self.mapping.uid)
    }

    pub fn mapped(&self) -> Principal {
        Principal::User(self.policy.domain, self.mapping.mapped_uid)
    }

    pub fn user_name(&self) -> &str {
        self.mapping.name
    }

    pub fn provider_slot(&self) -> u16 {
        self.mapping.slot
    }

    pub fn certificates(&self) -> (CertificateRef, Option<CertificateRef>) {
        (self.leaf, self.authority)
    }

    pub fn policy_sequence(&self) -> u64 {
        self.policy.sequence
    }

    pub fn effective(&self) -> (Domain, &IdSet64) {
        (self.policy.domain, &self.groups)
    }

    pub fn contains(&self, domain: Domain, gid: Gid) -> bool {
        self.policy.domain == domain && self.groups.contains(gid.0)
    }

    pub fn allows_named(&self, domain: Domain, name: &str) -> bool {
        self.policy.group_id(domain, name).is_some_and(|gid| self.contains(domain, gid))
    }

    pub fn allows_import(&self, serving: Domain) -> bool {
        self.allows_named(serving, "import")
    }
}
