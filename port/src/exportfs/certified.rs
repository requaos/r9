//! One certified principal per sealed export. No legacy reclaim or numerical UID projection.
use super::*;
use crypto::identity::{CertificateRef, Principal, VerifiedCredential};
use crypto::noise_ik::v2::Grant;
use r9_rbac::membership::EffectiveGroups;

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
}

pub(super) struct Scope {
    pub(super) binding: CertifiedExport,
    pub(super) authority: Arc<dyn ExportAuthority>,
}

pub(super) fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl ExportSession {
    /// Call only on a fresh session with the authenticated result from the same exchange.
    pub fn bind_certified(
        &mut self,
        peer: &VerifiedCredential<'_>,
        groups: &EffectiveGroups<'_>,
        grant: &[u8],
        authority: Arc<dyn ExportAuthority>,
    ) -> crate::Result<()> {
        let (domain, effective) = groups.effective();
        let (leaf, parent) = groups.certificates();
        let checked = Grant::check(grant, peer, domain).map_err(|_| "invalid v2 grant")?;
        if self.certified.is_some()
            || self.rbac.is_some()
            || !self.fids.is_empty()
            || !self.fid_meta.is_empty()
            || self.principal_uid != ANON_UID
            || !groups.allows_import(domain)
            || groups.provider_slot() != 0
            || peer.principal() != groups.origin()
            || leaf != peer.leaf().fields.reference
            || parent != peer.authority().map(|c| c.fields.reference)
            || self.peer_node != Some(peer.leaf().fields.node_id().0)
            || !same(&self.cap_token, checked.token)
            || !effective.iter().eq(checked.effective.iter())
        {
            return Err("v2 identity mismatch");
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
            return Err("unwitnessed v2 export");
        }
        self.session.disable_lz4_bulk();
        self.certified = Some(Scope { binding, authority });
        Ok(())
    }

    pub(super) fn check_certified(&self, message: &Msg) -> crate::Result<()> {
        let Some(scope) = &self.certified else { return Ok(()) };
        if self.rbac.is_some()
            || self.principal_uid != ANON_UID
            || self.peer_node != Some(scope.binding.peer)
            || !scope.authority.current(&scope.binding)
        {
            return Err("v2 export revoked");
        }
        let path = match message {
            Msg::Tattach { uname, aname, .. } if uname == &scope.binding.user => aname.as_slice(),
            Msg::Tflush { .. } => return Ok(()),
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
                    _ => return Err("unsupported v2 export operation"),
                };
                let meta = self.fid_meta.get(&fid).ok_or("unknown v2 fid")?;
                if meta.owner_client_id != self.client_id {
                    return Err("v2 owner changed");
                }
                &meta.path
            }
        };
        if !scope.authority.permits(&scope.binding, path, message) {
            return Err("v2 scope refused");
        }
        Ok(())
    }
}
