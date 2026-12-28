//! Host compiler for membership policies using the unified canonical image.
//! Policy input is numeric; only a verified serving-domain directory supplies
//! names. Empty role sections and default-only quotas still emit a canonical
//! `R9RBAC\0\0` image.

use alloc::string::String;
use alloc::vec::Vec;

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{Domain, Gid, RootPin, Uid};
pub use ds::idset64::IdSet64;

use super::{Error, GroupPolicy, PolicyLimits, resolve_group_token};
use crate::quota::QuotaPolicy;
use crate::wire;
use crate::{
    PermMask, PolicyTables, PrincipalRecord, ProjectionRecord, ProviderRecord, ScopeMode,
    ScopeRecord, SerializeError, SigningParams,
};

/// One immutable snapshot. Its pin also selects the policy signer and serving domain.
pub struct VerifiedLabels<'a>(VerifiedDirectory<'a>);

impl<'a> VerifiedLabels<'a> {
    /// Only the canonical `R9US` directory binds labels to full-width GIDs.
    pub fn verify_users(
        pin: &RootPin,
        domain: &str,
        signature: &[u8],
        body: &'a [u8],
        min_sequence: u64,
    ) -> Result<Self, Error> {
        if Domain::from_name(domain) != pin.domain {
            return Err(Error::InvalidDirectory);
        }
        VerifiedDirectory::verify(signature, body, pin, min_sequence)
            .map(Self)
            .map_err(|_| Error::InvalidDirectory)
    }

    pub fn sequence(&self) -> u64 {
        self.0.sequence()
    }

    pub fn digest(&self) -> &[u8; 32] {
        self.0.digest()
    }

    pub fn groups(&self) -> &[(Gid, &'a str)] {
        self.0.groups()
    }

    pub fn resolve_group(&self, token: &str) -> Result<Gid, Error> {
        resolve_group_token(&self.0, token)
    }

    /// Check both signatures' common pin and exact label agreement at the host boundary.
    /// Directory and policy sequence floors are independent.
    pub fn verify_policy<'image>(
        &self,
        image: &'image [u8],
        epoch: u16,
        min_sequence: u64,
        limits: PolicyLimits,
    ) -> Result<GroupPolicy<'image>, Error> {
        GroupPolicy::verify(image, &self.0, epoch, min_sequence, limits)
    }

    pub(crate) fn directory(&self) -> &VerifiedDirectory<'a> {
        &self.0
    }
}

#[derive(Clone)]
pub struct Provider {
    pub slot: u16,
    pub origin: Domain,
    pub enabled: bool,
    /// Serving-domain GIDs, even for a foreign provider.
    pub ceiling: IdSet64,
}

#[derive(Clone)]
pub struct Mapping {
    pub slot: u16,
    pub uid: Uid,
    pub mapped_uid: Uid,
    /// Serving-domain allowlist, not additional grants.
    pub projected: IdSet64,
}

#[derive(Clone, Copy)]
pub struct Projection {
    pub slot: u16,
    pub origin: Gid,
    pub serving: Gid,
}

#[derive(Clone)]
pub struct Policy {
    pub domain: Domain,
    pub sequence: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
    pub providers: Vec<Provider>,
    pub mappings: Vec<Mapping>,
    pub projections: Vec<Projection>,
}

fn map_serialize_error(error: SerializeError) -> Error {
    match error {
        SerializeError::Limit => Error::Limit,
        SerializeError::Allocation => Error::Allocation,
        SerializeError::InvalidDirectory => Error::InvalidDirectory,
        SerializeError::InvalidQuotaRecord => Error::InvalidRecord,
        SerializeError::DuplicateSectionKey => Error::Collision,
        SerializeError::UntrustedPolicy => Error::UntrustedPolicy,
        SerializeError::TableCountOverflow(_) | SerializeError::ArenaOffsetOverflow => {
            Error::Bounds
        }
        SerializeError::ReservedBitsSet | SerializeError::InvalidRecord => Error::InvalidRecord,
    }
}

impl Policy {
    /// Sort by wire keys, sign canonical unified image, then admit it through
    /// the shared reader before releasing bytes. Empty role sections confer no
    /// permissions; default quota profiles are always present.
    pub fn sign(
        mut self,
        directory: &VerifiedLabels<'_>,
        seed: &[u8; 32],
        limits: PolicyLimits,
    ) -> Result<Vec<u8>, Error> {
        let users = directory.directory();
        let pin = users.root();
        if self.domain != pin.domain
            || DalekEd25519.pubkey_from_seed(seed) != pin.key.ed25519_pub
        {
            return Err(Error::UntrustedPolicy);
        }
        self.providers.sort_unstable_by_key(|p| p.slot);
        self.mappings.sort_unstable_by_key(|m| (m.slot, m.uid.get()));
        self.projections.sort_unstable_by_key(|p| (p.slot, p.origin.0));

        let providers = self
            .providers
            .iter()
            .map(|provider| ProviderRecord {
                provider_slot: provider.slot,
                enabled: provider.enabled,
                crl_fail_closed: true,
                provider_domain_hash: provider.origin.0,
                group_ceiling: provider.ceiling.clone(),
                allowed_perm_ceiling: PermMask::EMPTY,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            })
            .collect::<Vec<_>>();
        let principals = self
            .mappings
            .iter()
            .map(|mapping| PrincipalRecord {
                provider_slot: mapping.slot,
                flags: 0,
                uid: mapping.uid,
                mapped_uid: mapping.mapped_uid,
                projected_groups: mapping.projected.clone(),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            })
            .collect::<Vec<_>>();
        let projections = self
            .projections
            .iter()
            .map(|projection| ProjectionRecord {
                provider_slot: projection.slot,
                origin_gid: projection.origin,
                serving_gid: projection.serving,
            })
            .collect::<Vec<_>>();
        let scopes = alloc::vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: String::from("/"),
            path_hash64: wire::scope_path_hash64(&pin.domain.0, "/"),
            scope_mode: ScopeMode::PosixGroupSet,
            stateless_epoch: 1,
            flags: 0,
        }];
        let tables = PolicyTables {
            domain_hash: pin.domain.0,
            anon_perm_ceiling: PermMask::EMPTY,
            anon_role: None,
            providers,
            claims: Vec::new(),
            scopes,
            scope_role_rules: Vec::new(),
            principals,
            projections,
            quota: QuotaPolicy::default(),
        };
        let params = SigningParams {
            issuer_kid: pin.key.kid.get(),
            flags: 0,
            policy_seq: self.sequence,
            issued_epoch: self.issued_epoch,
            min_valid_epoch: self.min_valid_epoch,
        };
        let image = crate::encode_signed_policy(&DalekEd25519, seed, &tables, users, &params)
            .map_err(map_serialize_error)?;
        directory.verify_policy(&image, self.issued_epoch, self.sequence, limits)?;
        Ok(image)
    }
}

#[cfg(test)]
mod tests;
