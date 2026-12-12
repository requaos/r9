//! rbac — stacked-role and subtree-ACL enforcement for the fossil path
//! layer (`R9-RBAC-01`).
//!
//! The enforcer holds one verified `R9RBAC01` policy. A path resolves to
//! its longest canonical scope prefix; every ancestor scope must grant
//! `WALK`, and the target scope must grant the operation's 16-bit mask.
//! Role inheritance, guardrail denies, per-user overrides and provider
//! ceilings are folded by the `r9-rbac` evaluator, so this layer performs
//! bitwise mask work only.
//!
//! Policy swap is one `Arc` replacement. An [`OpenHandle`] remembers the
//! generation and requested mask it was opened under; the next operation
//! after a swap re-evaluates against the new policy and fails closed if a
//! bit was withdrawn. No file is reopened and no client reconnects.

#![forbid(unsafe_code)]

use alloc::sync::Arc;
use alloc::vec::Vec;

use r9_rbac::{
    ANON_UID, DecodedPolicy, FEDERATED_UID_HIGH_BIT, HandlePermit, PermMask, PolicyScopeIndex,
    ResolvedPrincipalCtx, ScopeIndex,
};

use crate::{FossilError, Result};

/// The active, signature-verified policy image.
pub type CompiledPolicy = DecodedPolicy;

/// A session principal: a native UID, a mapped federated UID or `ANON_UID`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RbacCaller {
    pub uid: u32,
    pub claim_bits: u64,
}

impl RbacCaller {
    /// A native-domain principal.
    pub const fn native(uid: u32) -> Self {
        Self { uid, claim_bits: 0 }
    }

    /// The Tier-0 anonymous principal.
    pub const fn anonymous() -> Self {
        Self { uid: ANON_UID, claim_bits: 0 }
    }

    /// A federated principal already mapped into the high UID partition.
    pub const fn federated(mapped_local_uid: u32, claim_bits: u64) -> Self {
        Self { uid: mapped_local_uid, claim_bits }
    }
}

impl From<u32> for RbacCaller {
    fn from(uid: u32) -> Self {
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

    /// The signed, strictly monotonic policy sequence.
    pub fn policy_seq(&self) -> u64 {
        self.active.header.policy_seq
    }

    /// The local swap generation: changes even for a same-sequence reload.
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
    pub fn resolve(&self, caller: RbacCaller) -> Result<ResolvedPrincipalCtx> {
        if caller.uid == ANON_UID {
            return Ok(self.active.resolve_anonymous());
        }
        let (provider_slot, principal_uid) = if caller.uid >= FEDERATED_UID_HIGH_BIT {
            let principal = self
                .active
                .principals
                .iter()
                .find(|principal| principal.mapped_local_uid == caller.uid)
                .ok_or(FossilError::PermissionDenied)?;
            (principal.provider_slot, principal.principal_uid)
        } else {
            (0, caller.uid)
        };
        self.active
            .resolve_principal(provider_slot, principal_uid, caller.claim_bits)
            .ok_or(FossilError::PermissionDenied)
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
    pub fn effective_perms(&self, caller: RbacCaller, path: &[u8]) -> Result<PermMask> {
        let ctx = self.resolve(caller)?;
        let index = PolicyScopeIndex::new(&self.active);
        Ok(ctx.evaluate_scope(&index, self.scope_for(path)))
    }

    /// Checks the WALK chain and one target mask.
    pub fn check(&self, caller: RbacCaller, path: &[u8], need: PermMask) -> Result<()> {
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
        caller: RbacCaller,
        path: &[u8],
        requested: PermMask,
    ) -> Result<(u16, u32)> {
        self.check(caller, path, requested)?;
        Ok((self.scope_for(path), self.policy_seq() as u32))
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

    pub fn caller(&self) -> RbacCaller {
        self.caller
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
        let ctx = enforcer.resolve(self.caller)?;
        let index = PolicyScopeIndex::new(enforcer.policy());
        if !ctx.evaluate_scope(&index, self.permit.scope_id).contains(self.permit.open_req_perms) {
            return Err(FossilError::PermissionDenied);
        }
        self.permit.validated_policy_seq = enforcer.policy_seq() as u32;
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
    let (scope_id, policy_seq) = enforcer.check_open(caller, path, requested)?;
    Ok(OpenHandle {
        path: path.to_vec(),
        caller,
        permit: HandlePermit::new(scope_id, requested, policy_seq as u64),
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
    let ctx = enforcer.resolve(handle.caller)?;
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
