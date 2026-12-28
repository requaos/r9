//! Stacked-role and subtree ACL checks for Fossil path operations.
//!
//! Each path prefix resolves to its longest matching policy scope. Every
//! scope along the path, including the target, must grant `WALK`. The
//! target must also grant the requested mask after `r9-rbac` applies role
//! inheritance, guardrail denies, user overrides and provider ceilings.
//!
//! Policy swap is one `Arc` replacement. An [`OpenHandle`] remembers the
//! generation and requested mask it was opened under; the next operation
//! after a swap re-evaluates against the new policy and fails closed if a
//! bit was withdrawn. No file is reopened and no client reconnects.

#![forbid(unsafe_code)]

use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::identity::Uid;
use ds::idset64::IdSet64;
use r9_rbac::{
    DecodedPolicy, HandlePermit, PermMask, PolicyScopeIndex, ResolvedPrincipalCtx, ScopeIndex,
};

use crate::{FossilError, Result};

/// The active, signature-verified policy image.
pub type CompiledPolicy = DecodedPolicy;

/// A session principal: explicit local/foreign origin UID and its verified
/// granted group set. Anonymous is an explicit variant, never a sentinel UID.
#[derive(Clone)]
pub enum RbacCaller {
    Anonymous,
    User {
        provider_slot: u16,
        uid: Uid,
        granted_groups: IdSet64,
    },
}

impl core::fmt::Debug for RbacCaller {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Anonymous => f.write_str("Anonymous"),
            Self::User { provider_slot, uid, granted_groups } => f
                .debug_struct("User")
                .field("provider_slot", provider_slot)
                .field("uid", uid)
                .field("granted_groups", &granted_groups.iter().collect::<Vec<_>>())
                .finish(),
        }
    }
}

impl PartialEq for RbacCaller {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Anonymous, Self::Anonymous) => true,
            (
                Self::User { provider_slot: a, uid: b, granted_groups: c },
                Self::User { provider_slot: d, uid: e, granted_groups: g },
            ) => a == d && b == e && c.len() == g.len() && c.iter().eq(g.iter()),
            _ => false,
        }
    }
}

impl Eq for RbacCaller {}

impl RbacCaller {
    /// A serving-domain (provider slot 0) principal with no credential grants.
    pub fn native(uid: Uid) -> Self {
        Self::User { provider_slot: 0, uid, granted_groups: IdSet64::new() }
    }

    /// A serving-domain principal with its verified credential granted groups.
    pub fn native_with_groups(uid: Uid, granted_groups: IdSet64) -> Self {
        Self::User { provider_slot: 0, uid, granted_groups }
    }

    /// The Tier-0 anonymous principal.
    pub const fn anonymous() -> Self {
        Self::Anonymous
    }

    /// A foreign provider principal with explicit slot, origin UID, and grants.
    pub fn federated(provider_slot: u16, uid: Uid, granted_groups: IdSet64) -> Self {
        Self::User { provider_slot, uid, granted_groups }
    }
}

impl From<Uid> for RbacCaller {
    fn from(uid: Uid) -> Self {
        Self::native(uid)
    }
}

/// The active policy and its local generation.
#[derive(Clone, Debug)]
pub struct RbacEnforcer {
    active: Arc<CompiledPolicy>,
    generation: u64,
}

impl RbacEnforcer {
    pub fn new(policy: CompiledPolicy) -> Self {
        Self { active: Arc::new(policy), generation: 1 }
    }

    pub fn policy(&self) -> &CompiledPolicy {
        &self.active
    }

    /// Signed policy sequence. Reloads may reuse the current sequence.
    pub fn policy_seq(&self) -> u64 {
        self.active.header.policy_seq
    }

    /// Local generation, incremented even on same-sequence reloads until saturation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Atomically replaces the policy; an older sequence is refused.
    pub fn swap(&mut self, policy: CompiledPolicy) -> Result<u64> {
        let incoming = policy.header.policy_seq;
        let active = self.active.header.policy_seq;
        if incoming < active {
            return Err(FossilError::StaleRbacPolicy { incoming, active });
        }
        self.active = Arc::new(policy);
        self.generation = self.generation.saturating_add(1);
        Ok(self.generation)
    }

    /// Resolves the caller's roles and ceiling under the active policy.
    pub fn resolve(&self, caller: &RbacCaller) -> Result<ResolvedPrincipalCtx> {
        match caller {
            RbacCaller::Anonymous => Ok(self.active.resolve_anonymous()),
            RbacCaller::User { provider_slot, uid, granted_groups } => self
                .active
                .resolve_principal(*provider_slot, *uid, granted_groups)
                .ok_or(FossilError::PermissionDenied),
        }
    }

    /// Every distinct scope on the walk to `path`, root first.
    pub fn scopes_along(&self, path: &[u8]) -> Vec<u16> {
        let mut scopes = Vec::new();
        let mut prefix = alloc::vec![b'/'];
        scopes.push(self.scope_for_canon(&prefix));
        for part in components(path) {
            if prefix.len() > 1 {
                prefix.push(b'/');
            }
            prefix.extend_from_slice(part);
            let scope = self.scope_for_canon(&prefix);
            if scopes.last() != Some(&scope) {
                scopes.push(scope);
            }
        }
        scopes
    }

    /// The target scope for a path: the longest canonical prefix.
    pub fn scope_for(&self, path: &[u8]) -> u16 {
        self.scope_for_canon(&canonical_path(path))
    }

    fn scope_for_canon(&self, canon: &[u8]) -> u16 {
        let mut best = 0u16;
        let mut best_len = 0usize;
        for scope in &self.active.scopes {
            let prefix = scope.canon_path.as_bytes();
            if is_prefix(canon, prefix) && prefix.len() >= best_len {
                best = scope.scope_id;
                best_len = prefix.len();
            }
        }
        best
    }

    /// The effective mask at `path` for the caller.
    pub fn effective_perms(&self, caller: &RbacCaller, path: &[u8]) -> Result<PermMask> {
        let ctx = self.resolve(caller)?;
        let index = PolicyScopeIndex::new(&self.active);
        Ok(ctx.evaluate_scope(&index, self.scope_for(path)))
    }

    /// Checks the WALK chain and one target mask.
    pub fn check(&self, caller: &RbacCaller, path: &[u8], need: PermMask) -> Result<()> {
        let ctx = self.resolve(caller)?;
        let index = PolicyScopeIndex::new(&self.active);
        for scope in self.scopes_along(path) {
            if !ctx.evaluate_scope(&index, scope).contains(PermMask::WALK) {
                return Err(FossilError::PermissionDenied);
            }
        }
        if !ctx.evaluate_scope(&index, self.scope_for(path)).contains(need) {
            return Err(FossilError::PermissionDenied);
        }
        Ok(())
    }

    /// Checks that a requested open mask is fully granted at `path`.
    pub fn check_open(
        &self,
        caller: &RbacCaller,
        path: &[u8],
        requested: PermMask,
    ) -> Result<(u16, u64)> {
        self.check(caller, path, requested)?;
        Ok((self.scope_for(path), self.policy_seq()))
    }
}

/// An already-open handle with the policy generation it was validated under.
#[derive(Clone, Debug)]
pub struct OpenHandle {
    path: Vec<u8>,
    caller: RbacCaller,
    permit: HandlePermit,
    generation: u64,
}

impl OpenHandle {
    pub fn path(&self) -> &[u8] {
        &self.path
    }

    pub fn caller(&self) -> &RbacCaller {
        &self.caller
    }

    pub fn requested_perms(&self) -> PermMask {
        self.permit.open_req_perms
    }

    pub fn scope_id(&self) -> u16 {
        self.permit.scope_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Re-validates the handle against the active policy, if it advanced.
    pub fn revalidate(&mut self, enforcer: &RbacEnforcer) -> Result<()> {
        if self.generation == enforcer.generation() {
            return Ok(());
        }
        let (scope_id, policy_seq) =
            enforcer.check_open(&self.caller, &self.path, self.permit.open_req_perms)?;
        self.permit.scope_id = scope_id;
        self.permit.validated_policy_seq = policy_seq;
        self.generation = enforcer.generation();
        Ok(())
    }
}

/// Opens `path` under `requested` after the policy checks; the caller keeps
/// the handle across policy swaps and the next operation fences it.
pub fn open_handle(
    enforcer: &RbacEnforcer,
    caller: RbacCaller,
    path: &[u8],
    requested: PermMask,
) -> Result<OpenHandle> {
    let (scope_id, policy_seq) = enforcer.check_open(&caller, path, requested)?;
    Ok(OpenHandle {
        path: path.to_vec(),
        caller,
        permit: HandlePermit::new(scope_id, requested, policy_seq),
        generation: enforcer.generation(),
    })
}

/// An unrestricted handle for a filesystem with no policy attached.
pub fn open_unchecked(path: &[u8], caller: RbacCaller, requested: PermMask) -> OpenHandle {
    OpenHandle {
        path: path.to_vec(),
        caller,
        permit: HandlePermit::new(0, requested, 0),
        generation: 0,
    }
}

/// Re-checks a handle after a policy swap and returns the active mask.
pub fn revalidate_handle(enforcer: &RbacEnforcer, handle: &mut OpenHandle) -> Result<PermMask> {
    handle.revalidate(enforcer)?;
    let ctx = enforcer.resolve(&handle.caller)?;
    let index = PolicyScopeIndex::new(enforcer.policy());
    Ok(ctx.evaluate_scope(&index, handle.scope_id()))
}

/// The canonical absolute form of a fossil path: `/a/b`.
pub fn canonical_path(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'/');
    let mut first = true;
    for part in components(path) {
        if !first {
            out.push(b'/');
        }
        out.extend_from_slice(part);
        first = false;
    }
    out
}

/// The parent canonical path; `/` is its own parent.
pub fn parent_path(path: &[u8]) -> Vec<u8> {
    let canon = canonical_path(path);
    let Some(index) = canon.iter().rposition(|byte| *byte == b'/') else {
        return alloc::vec![b'/'];
    };
    if index == 0 { alloc::vec![b'/'] } else { canon[..index].to_vec() }
}

fn components(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.split(|byte| *byte == b'/').filter(|part| !part.is_empty())
}

fn is_prefix(path: &[u8], prefix: &[u8]) -> bool {
    if prefix == b"/" {
        return true;
    }
    path.starts_with(prefix)
        && (path.len() == prefix.len() || path.get(prefix.len()) == Some(&b'/'))
}

/// The `ScopeIndex` used by the enforcer is the policy's folded table; this
/// helper exposes the walk transition for callers that need it.
pub fn child_scope(policy: &CompiledPolicy, parent_scope_id: u16, segment: &[u8]) -> u16 {
    let index = PolicyScopeIndex::new(policy);
    index.advance_scope(parent_scope_id, segment).unwrap_or(parent_scope_id)
}
