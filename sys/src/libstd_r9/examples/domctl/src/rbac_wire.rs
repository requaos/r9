//! Deterministic `R9RBAC01` serializer, verifier and decoded-policy view.
//!
//! The byte layout lives in `r9-rbac` so the kernel/server evaluator and the
//! host compiler share one bounds-checked decoder.  This module adapts the
//! compiler's IR to that format and keeps the `domctl rbac explain` view.

#![forbid(unsafe_code)]

pub use crypto::cert::{Ed25519Signer, Ed25519Verifier};
pub use r9_rbac::{
    DecodedRbacHeader, PermMask, RBAC_HEADER_LEN, RBAC_MAGIC, RbacError, SerializeError,
    SigningParams,
};

use r9_rbac::{DecodedPolicy, PolicyTables};

use crate::rbac_compile::{
    CompiledClaimMapIr, CompiledPolicyIr, CompiledPrincipalIr, CompiledProviderIr, CompiledScopeIr,
    CompiledScopeRoleRuleIr,
};

pub const RBAC_VERSION_V1: u16 = 1;
pub const PROVIDER_REC_LEN: usize = r9_rbac::PROVIDER_REC_LEN;
pub const CLAIM_REC_LEN: usize = r9_rbac::CLAIM_REC_LEN;
pub const SCOPE_REC_LEN: usize = r9_rbac::SCOPE_REC_LEN;
pub const RULE_REC_LEN: usize = r9_rbac::RULE_REC_LEN;
pub const PRINCIPAL_REC_LEN: usize = r9_rbac::PRINCIPAL_REC_LEN;
pub const USER_OVERRIDE_REC_LEN: usize = r9_rbac::USER_OVERRIDE_REC_LEN;

/// A verified policy in the compiler's terms.
#[derive(Clone, Debug)]
pub struct DecodedPolicySnapshot {
    pub header: DecodedRbacHeader,
    pub providers: Vec<CompiledProviderIr>,
    pub claim_maps: Vec<CompiledClaimMapIr>,
    pub scopes: Vec<CompiledScopeIr>,
    pub scope_role_rules: Vec<CompiledScopeRoleRuleIr>,
    pub principals: Vec<CompiledPrincipalIr>,
}

impl DecodedPolicySnapshot {
    /// A view of freshly compiled IR, before signing.
    pub fn from_ir(ir: &CompiledPolicyIr) -> Self {
        Self {
            header: DecodedRbacHeader {
                version: RBAC_VERSION_V1,
                issuer_kid: 0,
                flags: 0,
                policy_seq: 0,
                issued_epoch: 0,
                min_valid_epoch: 0,
                anon_perm_ceiling: ir.anon_perm_ceiling,
                domain_hash: ir.domain_hash,
                provider_count: ir.providers.len() as u16,
                claim_count: ir.claim_maps.len() as u16,
                scope_count: ir.scopes.len() as u16,
                rule_count: ir.scope_role_rules.len() as u32,
                principal_count: ir.principals.len() as u16,
                arena_byte_len: 0,
                body_blake3: [0u8; 32],
                ed25519_sig: [0u8; 64],
            },
            providers: ir.providers.clone(),
            claim_maps: ir.claim_maps.clone(),
            scopes: ir.scopes.clone(),
            scope_role_rules: ir.scope_role_rules.clone(),
            principals: ir.principals.clone(),
        }
    }

    pub fn from_decoded(policy: &DecodedPolicy) -> Self {
        Self {
            header: policy.header.clone(),
            providers: policy.providers.clone(),
            claim_maps: policy.claim_maps.clone(),
            scopes: policy.scopes.clone(),
            scope_role_rules: policy.scope_role_rules.clone(),
            principals: policy.principals.clone(),
        }
    }

    pub fn to_decoded_policy(&self) -> DecodedPolicy {
        DecodedPolicy {
            header: self.header.clone(),
            providers: self.providers.clone(),
            claim_maps: self.claim_maps.clone(),
            scopes: self.scopes.clone(),
            scope_role_rules: self.scope_role_rules.clone(),
            principals: self.principals.clone(),
        }
    }

    /// The effective mask for a principal on one scope, with the provider
    /// ceiling applied last (the precedence stack from R9-RBAC-01 §2.4).
    pub fn eval_principal_perm(&self, principal: &CompiledPrincipalIr, scope_id: u16) -> PermMask {
        let ceiling = self
            .providers
            .iter()
            .find(|provider| provider.provider_slot == principal.provider_slot)
            .map_or(PermMask::EMPTY, |provider| {
                if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY }
            });
        let mut allow = PermMask::EMPTY;
        let mut guard = PermMask::EMPTY;
        for &role_id in &principal.active_roles {
            let key = ((scope_id as u32) << 16) | role_id as u32;
            if let Ok(index) = self.scope_role_rules.binary_search_by_key(&key, |rule| {
                ((rule.scope_id as u32) << 16) | rule.role_id as u32
            }) {
                let rule = &self.scope_role_rules[index];
                allow = allow.union(rule.allow);
                guard = guard.union(rule.guard_deny);
            }
        }
        let mut net = allow.difference(guard);
        for override_spec in &principal.overrides {
            if override_spec.scope_id == scope_id {
                net = net.union(override_spec.allow).difference(override_spec.deny);
                break;
            }
        }
        net.intersect(ceiling)
    }
}

/// Serializes and signs `CompiledPolicyIr` as `/n/dom/<dom>/rbac.policy`.
pub fn encode_signed_rbac_policy<S: Ed25519Signer>(
    signer: &S,
    signing_key: &[u8; 32],
    ir: &CompiledPolicyIr,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    let tables = PolicyTables {
        domain_hash: ir.domain_hash,
        anon_perm_ceiling: ir.anon_perm_ceiling,
        providers: ir.providers.clone(),
        claim_maps: ir.claim_maps.clone(),
        scopes: ir.scopes.clone(),
        scope_role_rules: ir.scope_role_rules.clone(),
        principals: ir.principals.clone(),
    };
    r9_rbac::encode_signed_policy(signer, signing_key, &tables, params)
}

/// Decodes and verifies an `R9RBAC01` image.
pub fn decode_and_verify_rbac_policy<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
) -> Result<DecodedPolicySnapshot, RbacError> {
    let decoded = r9_rbac::decode_and_verify(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        lookup_authority_pub,
    )?;
    Ok(DecodedPolicySnapshot::from_decoded(&decoded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::DalekEd25519;

    fn tiny_ir() -> CompiledPolicyIr {
        crate::rbac_compile::compile_nix_to_ir(
            "acme.r9",
            r#"{ mesh.rbac = { roles = { reader = { acls."/pub" = { grant = [ "walk" "read" ]; }; }; }; memberships = { reader = [ "local:1001" ]; }; }; }"#,
            None,
        )
        .unwrap()
    }

    #[test]
    fn roundtrips_compiled_policy() {
        let ir = tiny_ir();
        let seed = [0x42u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let bytes = encode_signed_rbac_policy(
            &DalekEd25519,
            &seed,
            &ir,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 3,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        let snapshot =
            decode_and_verify_rbac_policy(&DalekEd25519, &bytes, &ir.domain_hash, 3, |_| {
                Some(pubkey)
            })
            .unwrap();
        assert_eq!(snapshot.header.policy_seq, 3);
        assert_eq!(snapshot.scopes[0].canon_path, "/");
    }
}
