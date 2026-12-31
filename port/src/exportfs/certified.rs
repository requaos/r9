//! One certified principal per sealed export, with live revocation and RBAC/quota binding.
use super::*;
use crypto::identity::{CertificateRef, Principal, VerifiedCredential};
use crypto::noise_ik::Grant;
use r9_rbac::membership::EffectiveGroups;

use crate::quota_enforcer::ServingAuthorityKey;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CertifiedExport {
    pub origin: Principal,
    pub mapped: Principal,
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub effective_digest: [u8; 32],
    pub peer: [u8; 16],
    pub user: Vec<u8>,
    pub epoch: u16,
    pub sequence: u64,
}

/// The owner supplies a pinned, nonblocking view and enforces per-path export policy.
pub trait ExportAuthority: Send + Sync {
    fn current(&self, binding: &CertifiedExport) -> bool;
    fn permits(&self, binding: &CertifiedExport, base: &[u8], message: &Msg) -> bool;
    /// Optional unified RBAC policy bound into the certified session.
    fn policy(&self) -> Option<RbacPolicyHandle> {
        None
    }
    /// The serving domain/authority key that scopes shared quota/lease meters.
    fn serving_authority_key(&self) -> Option<ServingAuthorityKey> {
        None
    }
    /// Successor-publication identity/credential/effective-set check against
    /// the staged policy. Default preserves [`Self::current`].
    fn successor_current(&self, binding: &CertifiedExport, _staged: &DecodedPolicy) -> bool {
        self.current(binding)
    }
    /// Successor check against the exact staged publication snapshot (policy
    /// and CRL) being installed, when available.
    fn successor_current_with_snapshot(
        &self,
        binding: &CertifiedExport,
        staged: &DecodedPolicy,
        _snapshot: Option<&crate::mesh::certified::PublicationSnapshot>,
    ) -> bool {
        self.successor_current(binding, staged)
    }
}

pub(super) struct Scope {
    pub(super) binding: CertifiedExport,
    pub(super) authority: Arc<dyn ExportAuthority>,
    pub(super) provider_slot: u16,
    pub(super) granted_groups: IdSet64,
}

impl Scope {
    #[cfg(test)]
    pub(super) fn for_test(
        binding: CertifiedExport,
        authority: Arc<dyn ExportAuthority>,
        provider_slot: u16,
        granted_groups: IdSet64,
    ) -> Scope {
        Scope { binding, authority, provider_slot, granted_groups }
    }
}

pub(super) fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn user_principal(principal: Principal) -> Option<(crypto::identity::Domain, Uid)> {
    match principal {
        Principal::User(domain, uid) => Some((domain, uid)),
        _ => None,
    }
}

impl ExportSession {
    /// Call only on a fresh session with the authenticated result from the same exchange.
    /// Binds the canonical grant, full certificate references, unified RBAC identity and
    /// quota ownership before any fid or operation is accepted.
    pub fn bind_certified(
        &mut self,
        peer: &VerifiedCredential<'_>,
        groups: &EffectiveGroups<'_>,
        grant: &[u8],
        authority: Arc<dyn ExportAuthority>,
    ) -> crate::Result<()> {
        let (domain, effective) = groups.effective();
        let (leaf, parent) = groups.certificates();
        let checked =
            Grant::check(grant, peer, domain).map_err(|_| "certified identity mismatch")?;
        if self.certified.is_some()
            || !self.fids.is_empty()
            || !self.fid_meta.is_empty()
            || !self.fid_generations.is_empty()
            || !groups.allows_import(domain)
            || peer.principal() != groups.origin()
            || leaf != peer.leaf().fields.reference
            || parent != peer.authority().map(|c| c.fields.reference)
            || self.peer_node != Some(peer.leaf().fields.node_id().0)
            || !same(&self.cap_token, checked.token)
            || !effective.iter().eq(checked.effective.iter())
        {
            return Err("certified identity mismatch");
        }
        let Some((_origin_domain, origin_uid)) = user_principal(groups.origin()) else {
            return Err("certified identity mismatch");
        };
        let Some((mapped_domain, mapped_uid)) = user_principal(groups.mapped()) else {
            return Err("certified identity mismatch");
        };
        if mapped_domain != domain {
            return Err("certified identity mismatch");
        }
        let provider_slot = groups.provider_slot();
        let identity = if provider_slot == 0 {
            VerifiedIdentity::domain_member(0, origin_uid, mapped_uid, groups.policy_sequence())
        } else {
            VerifiedIdentity::federated(
                provider_slot,
                origin_uid,
                mapped_uid,
                groups.policy_sequence(),
            )
        }
        .with_granted_groups(peer.granted_groups().clone());
        identity.validate().map_err(|_| "certified identity mismatch")?;
        if let Some(existing) = &self.verified_identity {
            if existing.provider_slot != provider_slot
                || existing.principal_uid != Some(origin_uid)
                || existing.mapped_uid != Some(mapped_uid)
            {
                return Err("certified identity mismatch");
            }
        }
        if self.principal_uid.is_some_and(|uid| uid != origin_uid) {
            return Err("certified identity mismatch");
        }
        if self.rbac.is_none() {
            if let Some(policy) = authority.policy() {
                self.set_rbac_policy(policy);
            }
        }
        if self.rbac.is_some() && self.quota_table.is_none() {
            let table = match authority.serving_authority_key() {
                Some(key) => crate::quota_enforcer::try_registry_table_for_key(key)
                    .ok_or("quota registry full")?,
                None => return Err("quota authority unavailable"),
            };
            self.quota_table = Some(table);
        }
        if let Some(handle) = &self.rbac {
            let node = LockNode::new();
            if handle.lock(&node).domain() != domain {
                return Err("certified identity mismatch");
            }
        }
        let binding = CertifiedExport {
            origin: groups.origin(),
            mapped: groups.mapped(),
            leaf,
            parent,
            effective_digest: grant[80..112].try_into().map_err(|_| "short grant")?,
            peer: peer.leaf().fields.node_id().0,
            user: groups.user_name().as_bytes().to_vec(),
            epoch: checked.server_epoch,
            sequence: groups.policy_sequence(),
        };
        if !authority.current(&binding) {
            return Err("unwitnessed certified export");
        }
        self.session.disable_lz4_bulk();
        self.principal_uid = Some(origin_uid);
        self.verified_identity = Some(identity);
        self.certified = Some(Scope {
            binding,
            authority,
            provider_slot,
            granted_groups: peer.granted_groups().clone(),
        });
        Ok(())
    }

    pub(super) fn check_certified_identity(&self, scope: &Scope) -> crate::Result<()> {
        let Some((_, origin_uid)) = user_principal(scope.binding.origin) else {
            return Err("certified export revoked");
        };
        let Some((_, mapped_uid)) = user_principal(scope.binding.mapped) else {
            return Err("certified export revoked");
        };
        let Some(identity) = &self.verified_identity else {
            return Err("certified export revoked");
        };
        if self.peer_node != Some(scope.binding.peer)
            || self.principal_uid != Some(origin_uid)
            || identity.provider_slot != scope.provider_slot
            || identity.principal_uid != Some(origin_uid)
            || identity.mapped_uid != Some(mapped_uid)
            || identity.granted_groups.len() != scope.granted_groups.len()
            || !identity.granted_groups.iter().eq(scope.granted_groups.iter())
        {
            return Err("certified export revoked");
        }
        Ok(())
    }

    pub(super) fn check_certified_binding(&self, scope: &Scope) -> crate::Result<()> {
        self.check_certified_identity(scope)?;
        if !scope.authority.current(&scope.binding) {
            return Err("certified export revoked");
        }
        Ok(())
    }

    pub(super) fn check_certified_current(&self) -> crate::Result<()> {
        let Some(scope) = &self.certified else { return Ok(()) };
        self.check_certified_binding(scope)
    }

    pub(super) fn check_certified_for_fid(&self, message: &Msg, fid: u32) -> crate::Result<()> {
        let Some(scope) = &self.certified else { return Ok(()) };
        self.check_certified_binding(scope)?;
        let meta = self.fid_meta.get(&fid).ok_or("unknown certified fid")?;
        if meta.owner_client_id != self.client_id {
            return Err("certified owner changed");
        }
        if super::validate_export_path(&meta.path).is_err() {
            return Err("certified scope refused");
        }
        if !scope.authority.permits(&scope.binding, &meta.path, message) {
            return Err("certified scope refused");
        }
        Ok(())
    }

    pub(super) fn check_certified(&self, message: &Msg) -> crate::Result<()> {
        let Some(scope) = &self.certified else { return Ok(()) };
        self.check_certified_binding(scope)?;
        let mut attach_identity_ok = true;
        let path: &[u8] = match message {
            Msg::Tattach { uname, aname, .. } => {
                attach_identity_ok =
                    uname == &scope.binding.user && aname.is_empty();
                b"/"
            }
            Msg::Tflush { .. } => b"/",
            _ => {
                let fid = match message {
                    Msg::Tstream { fid_handle, .. } => StatefulHandle::from_wire(fid_handle)
                        .ok()
                        .and_then(|h| meta_fid(&self.fid_meta, h))
                        .ok_or("unknown stream fid")?,
                    Msg::Twalk { fid, .. }
                    | Msg::Topen { fid, .. }
                    | Msg::Tread { fid, .. }
                    | Msg::Twrite { fid, .. }
                    | Msg::Tclunk { fid }
                    | Msg::Tcreate { fid, .. }
                    | Msg::Tremove { fid }
                    | Msg::Tstat { fid }
                    | Msg::Twstat { fid, .. } => *fid,
                    _ => return Err("unsupported certified export operation"),
                };
                let meta = self.fid_meta.get(&fid).ok_or("unknown certified fid")?;
                if meta.owner_client_id != self.client_id {
                    return Err("certified owner changed");
                }
                &meta.path
            }
        };
        if super::validate_export_path(path).is_err() || !attach_identity_ok {
            return Err("certified scope refused");
        }
        if !scope.authority.permits(&scope.binding, path, message) {
            return Err("certified scope refused");
        }
        Ok(())
    }
}
