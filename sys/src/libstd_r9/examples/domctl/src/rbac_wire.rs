//! Canonical unified `R9RBAC\0\0` wire API re-exports for `domctl rbac`.
//!
//! The single codec, evaluator, record layout, labels, and limits live in
//! `r9-rbac`; `domctl` holds no duplicate wire format.

#![forbid(unsafe_code)]

pub use crypto::key::{Ed25519Signer, Ed25519Verifier};
pub use r9_rbac::*;
pub use r9_rbac::wire;

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::key::DalekEd25519;
    use crypto::identity::directory::VerifiedDirectory;
    use crypto::identity::{
        AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid, directory,
    };
    use r9_rbac::{QuotaProfile, QuotaProfileId, decode_and_verify, encode_signed_policy};

    const SEED: [u8; 32] = [0x42; 32];
    const ISSUER: [u8; 16] = [0x42; 16];
    const USERS: &[u8] =
        b"1001:larry::\n1002:curly::\ng64:dev:larry:larry\ng4294967297:import:larry:larry\n";

    fn directory_for<'a>(domain: &str, body: &'a [u8], seed: &[u8; 32]) -> VerifiedDirectory<'a> {
        let pin = RootPin {
            domain: Domain::from_name(domain),
            key: AuthorityKey {
                issuer_id: IssuerId::new(ISSUER).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
            },
        };
        let sig = directory::sign(&pin, 1, body, seed).unwrap();
        VerifiedDirectory::verify(&sig, body, &pin, 1).unwrap()
    }

    fn sign(
        ir: &crate::rbac_compile::CompiledPolicyIr,
        directory: &VerifiedDirectory<'_>,
        seed: &[u8; 32],
        seq: u64,
    ) -> Vec<u8> {
        let tables = ir.policy_tables();
        encode_signed_policy(
            &DalekEd25519,
            seed,
            &tables,
            directory,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .unwrap()
    }

    fn tiny_ir() -> crate::rbac_compile::CompiledPolicyIr {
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
        let directory = directory_for("acme.r9", USERS, &SEED);
        let pubkey = DalekEd25519.pubkey_from_seed(&SEED);
        let bytes = sign(&ir, &directory, &SEED, 3);
        let snapshot = decode_and_verify(
            &DalekEd25519,
            &bytes,
            &ir.domain_hash,
            3,
            1,
            directory.root(),
            &directory,
        )
        .unwrap();
        assert_eq!(snapshot.header.policy_seq, 3);
        assert_eq!(snapshot.scopes[0].canon_path, "/");
        assert_eq!(&bytes[0..8], b"R9RBAC\0\0");
        assert_eq!(&bytes[8..10], &[0, 0]);
        assert_eq!(pubkey, directory.root().key.ed25519_pub);
    }

    const QUOTA_SAMPLE: &str = r#"# preserve me
{ config, lib, ... }:
{
  networking.domain = "acme.r9";
  mesh.rbac = {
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
        groups = [ "dev" ];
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
      groupCeiling = [ "dev" ];
      ceilingQuota = "providerCeil";
    };
    principalOverrides = {
      "local:1001" = {
        quota = "devHigh";
        acls."/gpu" = { allow = [ "write" ]; };
      };
      "north.roads.r9:1002" = {
        mappedUid = "1002";
        quota = "devHigh";
      };
    };
  };
}
"#;

    #[test]
    fn quota_policy_compiles_signs_and_explains_effective_quota() {
        let dir = directory_for("acme.r9", USERS, &SEED);
        let ir = crate::rbac_compile::compile_nix_to_ir_with_directory(
            "acme.r9",
            QUOTA_SAMPLE,
            None,
            Some(&dir),
        )
        .expect("quota policy compiles");
        assert_eq!(
            ir.quota_profile_names,
            vec!["unlimited", "defaultAnon", "devHigh", "gpuGuard", "providerCeil"]
        );
        assert_eq!(ir.quota.profiles.len(), 5);
        assert!(!ir.quota.bindings.is_empty());
        let directory = directory_for("acme.r9", USERS, &SEED);
        let bytes = sign(&ir, &directory, &SEED, 7);
        assert_eq!(&bytes[0..8], b"R9RBAC\0\0");
        assert_eq!(&bytes[8..10], &[0, 0]);
        let policy = decode_and_verify(
            &DalekEd25519,
            &bytes,
            &ir.domain_hash,
            7,
            1,
            directory.root(),
            &directory,
        )
        .unwrap();
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(policy.quota, ir.quota);

        let gpu_scope = policy.scope_by_path("/gpu").unwrap().scope_id;
        let pub_scope = policy.scope_by_path("/pub").unwrap().scope_id;
        let empty = r9_rbac::membership::writer::IdSet64::new();
        let member = policy
            .resolve_principal(0, Uid::new(1001).unwrap(), &empty)
            .unwrap();
        let eff = policy.effective_permission(&member, gpu_scope).unwrap();
        assert_eq!(
            eff.quota,
            QuotaProfile {
                sustained_bps: 5 * 1024 * 1024,
                burst_bytes: 1024 * 1024,
                max_iops: 150,
                max_stateful_fids: 32,
                qos_class: 2,
                flags: 0x02,
            }
        );
        assert_eq!(eff.quota_id, Some(QuotaProfileId(3)));

        let fed = policy
            .resolve_principal(1, Uid::new(1002).unwrap(), &empty)
            .unwrap();
        let eff_fed = policy.effective_permission(&fed, pub_scope).unwrap();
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
        assert_eq!(eff_fed.quota_id, Some(QuotaProfileId(4)));
        assert_eq!(fed.mapped_uid, Some(Uid::new(1002).unwrap()));

        let anon = policy.resolve_anonymous();
        let eff_anon = policy.effective_permission(&anon, pub_scope).unwrap();
        assert_eq!(eff_anon.quota, QuotaProfile::default_anon());
        assert_eq!(eff_anon.quota_id, Some(QuotaProfileId::DEFAULT_ANON));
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
        let legacy_groups = r#"{ mesh.rbac.groups64 = { dev = 0; }; }"#;
        assert!(matches!(
            crate::rbac_compile::compile_nix_to_ir("acme.r9", legacy_groups, None),
            Err(crate::rbac_compile::CompileError::RemovedField(_))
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
        let dir = directory_for("acme.r9", USERS, &SEED);
        let ir = crate::rbac_compile::compile_nix_to_ir_with_directory(
            "acme.r9",
            &updated,
            None,
            Some(&dir),
        )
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
        let ir2 = crate::rbac_compile::compile_nix_to_ir_with_directory(
            "acme.r9",
            &updated2,
            None,
            Some(&dir),
        )
        .unwrap();
        let id = ir2
            .quota_profile_names
            .iter()
            .position(|name| name == "custom")
            .unwrap() as u16;
        assert_eq!(ir2.quota.profiles[id as usize].sustained_bps, 50 * 1024 * 1024);
    }
}
