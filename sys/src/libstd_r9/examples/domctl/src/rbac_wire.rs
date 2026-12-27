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

use r9_rbac::{DecodedPolicy, DecodedPolicyV2, PolicyTables, QuotaPolicy};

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
    pub quota: QuotaPolicy,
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
            quota: ir.quota.clone(),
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
            quota: QuotaPolicy::default_v1(),
        }
    }

    pub fn from_decoded_v2(policy: &DecodedPolicyV2) -> Self {
        Self {
            header: policy.base.header.clone(),
            providers: policy.base.providers.clone(),
            claim_maps: policy.base.claim_maps.clone(),
            scopes: policy.base.scopes.clone(),
            scope_role_rules: policy.base.scope_role_rules.clone(),
            principals: policy.base.principals.clone(),
            quota: policy.quota.clone(),
        }
    }

    pub fn to_decoded_policy_v2(&self) -> DecodedPolicyV2 {
        DecodedPolicyV2 { base: self.to_decoded_policy(), quota: self.quota.clone() }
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
    if ir.quota == QuotaPolicy::default_v1() {
        r9_rbac::encode_signed_policy(signer, signing_key, &tables, params)
    } else {
        r9_rbac::encode_signed_policy_v2(signer, signing_key, &tables, &ir.quota, params)
    }
}

/// Decodes and verifies an `R9RBAC01` image.
pub fn decode_and_verify_rbac_policy<V: Ed25519Verifier>(
    verifier: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
) -> Result<DecodedPolicySnapshot, RbacError> {
    let decoded = r9_rbac::decode_and_verify_v2(
        verifier,
        raw,
        expected_domain_hash,
        min_accepted_seq,
        lookup_authority_pub,
    )?;
    Ok(DecodedPolicySnapshot::from_decoded_v2(&decoded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::DalekEd25519;
    use r9_rbac::{QuotaProfile, QuotaProfileId};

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

    const QUOTA_SAMPLE: &str = r#"# preserve me
{ config, lib, ... }:
{
  networking.domain = "acme.r9";
  mesh.rbac = {
    groups64 = { dev = 0; };
    quotaProfiles = {
      devHigh = {
        sustainedBps = "100M";
        burstBytes = "16M";
        maxIops = 5000;
        maxFids = 2048;
        qosClass = "member";
        elastic = true;
      };
      gpuGuard = {
        sustainedBps = "5M";
        burstBytes = "1M";
        maxIops = 150;
        maxFids = 32;
        qosClass = "federated";
        hardReject = true;
      };
      providerCeil = {
        sustainedBps = "2M";
        burstBytes = "512K";
        maxIops = 100;
        maxFids = 16;
        qosClass = "federated";
        denyBulkOnCongestion = true;
      };
    };
    roles = {
      dev = {
        groups64 = [ "dev" ];
        quota = "devHigh";
        acls = {
          "/" = { grant = [ "walk" "read" "stat" ]; };
          "/gpu" = { grant = [ "walk" "read" "write" ]; };
          "/pub" = { grant = [ "walk" "read" ]; };
        };
      };
    };
    memberships = {
      dev = [ "local:1001" "north.roads.r9:1002" ];
    };
    scopes = {
      "/gpu" = { guardrailQuota = "gpuGuard"; };
      "/pub" = { roleQuotas = { dev = "unlimited"; }; };
    };
    federation.providers."north.roads.r9" = {
      slot = 1;
      allowedPermCeiling = [ "walk" "read" "stat" ];
      allowedGroups64Ceiling = [ "dev" ];
      ceilingQuota = "providerCeil";
    };
    principalOverrides = {
      "local:1001" = {
        quota = "devHigh";
        acls."/gpu" = { allow = [ "write" ]; };
      };
    };
  };
}
"#;

    #[test]
    fn quota_policy_compiles_signs_v2_and_explains_effective_quota() {
        let ir = crate::rbac_compile::compile_nix_to_ir("acme.r9", QUOTA_SAMPLE, None)
            .expect("quota policy compiles");
        assert_eq!(ir.quota_profile_names, vec!["unlimited", "defaultAnon", "devHigh", "gpuGuard", "providerCeil"]);
        assert_eq!(ir.quota.profiles.len(), 5);
        assert!(!ir.quota.bindings.is_empty());
        let seed = [0x24u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let bytes = encode_signed_rbac_policy(
            &DalekEd25519,
            &seed,
            &ir,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 7,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap();
        assert_eq!(&bytes[0..8], b"R9RBAC02");
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 2);
        let snapshot =
            decode_and_verify_rbac_policy(&DalekEd25519, &bytes, &ir.domain_hash, 7, |_| {
                Some(pubkey)
            })
            .unwrap();
        assert_eq!(snapshot.header.version, 2);
        assert_eq!(snapshot.header.policy_seq, 7);
        assert_eq!(snapshot.quota, ir.quota);
        let policy_v2 = snapshot.to_decoded_policy_v2();

        // Member at /gpu: devHigh role + override clamped by gpuGuard guardrail.
        let gpu_scope = policy_v2.scope_by_path("/gpu").unwrap().scope_id;
        let pub_scope = policy_v2.scope_by_path("/pub").unwrap().scope_id;
        let member = policy_v2.resolve_principal(0, 1001, 0).unwrap();
        let eff = policy_v2.effective_permission(&member, gpu_scope).unwrap();
        assert_eq!(eff.quota, QuotaProfile {
            sustained_bps: 5 * 1024 * 1024,
            burst_bytes: 1024 * 1024,
            max_iops: 150,
            max_stateful_fids: 32,
            qos_class: 2,
            flags: 0x02,
        });
        assert_eq!(eff.quota_id, QuotaProfileId(3));

        // Federated principal at /pub: role-scope unlimited clamped by provider ceiling.
        let fed = policy_v2.resolve_principal(1, 1002, 0).unwrap();
        let eff_fed = policy_v2.effective_permission(&fed, pub_scope).unwrap();
        assert_eq!(
            eff_fed.quota,
            QuotaProfile {
                sustained_bps: 2 * 1024 * 1024,
                burst_bytes: 512 * 1024,
                max_iops: 100,
                max_stateful_fids: 16,
                qos_class: 2,
                flags: 0x04,
            }
        );
        assert_eq!(eff_fed.quota_id, QuotaProfileId(4));

        // Anonymous ceiling always clamps to DEFAULT_ANON.
        let anon = policy_v2.resolve_anonymous();
        let eff_anon = policy_v2.effective_permission(&anon, pub_scope).unwrap();
        assert_eq!(eff_anon.quota, QuotaProfile::default_anon());
        assert_eq!(eff_anon.quota_id, QuotaProfileId::DEFAULT_ANON);
    }

    #[test]
    fn quota_policy_rejects_bad_profiles_quantities_and_references() {
        let overflow = r#"{ mesh.rbac.quotaProfiles.big = { sustainedBps = "999999999999999999999T"; burstBytes = "1M"; maxIops = 1; maxFids = 1; qosClass = "member"; }; }"#;
        assert!(matches!(
            crate::rbac_compile::compile_nix_to_ir("acme.r9", overflow, None),
            Err(crate::rbac_compile::CompileError::InvalidQuotaProfile(_))
        ));
        let bad_qos = r#"{ mesh.rbac.quotaProfiles.p = { sustainedBps = "1M"; burstBytes = "1K"; maxIops = 1; maxFids = 1; qosClass = "turbo"; }; }"#;
        assert!(matches!(
            crate::rbac_compile::compile_nix_to_ir("acme.r9", bad_qos, None),
            Err(crate::rbac_compile::CompileError::InvalidQuotaProfile(_))
        ));
        let unknown = r#"{ mesh.rbac.roles.dev.quota = "missing"; }"#;
        assert!(matches!(
            crate::rbac_compile::compile_nix_to_ir("acme.r9", unknown, None),
            Err(crate::rbac_compile::CompileError::UnknownQuotaProfile(_))
        ));
        let unknown_field = r#"{ mesh.rbac.quotaProfiles.p = { sustainedBps = "1M"; burstBytes = "1K"; maxIops = 1; maxFids = 1; qosClass = "member"; bogus = true; }; }"#;
        assert!(matches!(
            crate::rbac_compile::compile_nix_to_ir("acme.r9", unknown_field, None),
            Err(crate::rbac_compile::CompileError::InvalidQuotaProfile(_))
        ));
    }

    #[test]
    fn quota_cst_verbs_preserve_comments_and_compile() {
        use crate::rbac_cst::{RbacMutation, apply_mutations_lossless};
        let mutations = vec![
            RbacMutation::QuotaProfileSet {
                name: "custom".to_owned(),
                sustained_bps: "40M".to_owned(),
                burst_bytes: "4M".to_owned(),
                max_iops: 800,
                max_fids: 256,
                qos_class: "federated".to_owned(),
                elastic: true,
                hard_reject: false,
                deny_bulk_on_congestion: true,
            },
            RbacMutation::ScopeQuota {
                scope: "/gpu".to_owned(),
                role: None,
                quota: "custom".to_owned(),
            },
            RbacMutation::ScopeQuota {
                scope: "/pub".to_owned(),
                role: Some("dev".to_owned()),
                quota: "custom".to_owned(),
            },
            RbacMutation::ProviderCeilingQuota {
                provider: "north.roads.r9".to_owned(),
                quota: "custom".to_owned(),
            },
        ];
        let updated = apply_mutations_lossless(QUOTA_SAMPLE, &mutations).expect("lossless edits");
        assert!(updated.starts_with("# preserve me\n"));
        assert!(updated.contains("quotaProfiles = {"));
        assert!(updated.contains("custom = {"));
        assert!(updated.contains("guardrailQuota = \"custom\";"));
        let ir = crate::rbac_compile::compile_nix_to_ir("acme.r9", &updated, None)
            .expect("mutated quota config compiles");
        assert!(ir.quota_profile_names.iter().any(|name| name == "custom"));
        assert!(ir.quota.bindings.len() > 3);
        // Replacing an existing profile preserves comments outside the node.
        let updated2 = apply_mutations_lossless(
            &updated,
            &[RbacMutation::QuotaProfileSet {
                name: "custom".to_owned(),
                sustained_bps: "50M".to_owned(),
                burst_bytes: "4M".to_owned(),
                max_iops: 900,
                max_fids: 256,
                qos_class: "federated".to_owned(),
                elastic: true,
                hard_reject: false,
                deny_bulk_on_congestion: true,
            }],
        )
        .expect("profile replacement");
        assert!(updated2.starts_with("# preserve me\n"));
        let ir2 = crate::rbac_compile::compile_nix_to_ir("acme.r9", &updated2, None).unwrap();
        let id = ir2
            .quota_profile_names
            .iter()
            .position(|name| name == "custom")
            .unwrap() as u16;
        assert_eq!(ir2.quota.profiles[id as usize].sustained_bps, 50 * 1024 * 1024);
    }
}
