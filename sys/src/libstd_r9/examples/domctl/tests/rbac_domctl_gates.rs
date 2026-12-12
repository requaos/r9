//! The R9-RBAC-01 verification gates, host-runnable via
//! `cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use crypto::cert::{DalekEd25519, Ed25519Signer};
use r9_rbac::{
    HandleCheck, HandlePermit, LeaseHolder, LeaseMode, PermMask, PolicyScopeIndex,
    lease_clients_to_revoke, stateless_cap_epoch_current,
};

use domctl::rbac_cmd::run_rbac_cli;
use domctl::rbac_compile::{CompileError, compile_nix_to_ir, normalize_scope_path};
use domctl::rbac_cst::{ListEdit, RbacMutation, RoleAclField, apply_mutations_lossless};
use domctl::rbac_wire::{SigningParams, decode_and_verify_rbac_policy, encode_signed_rbac_policy};

const SAMPLE_RBAC_NIX: &str = r#"# Top-level operator header comment — MUST survive every CST edit!
{ config, lib, ... }:
{
  networking.domain = "acme.r9";
  mesh.rbac = {
    # 64-bit group bit projections
    groups64 = {
      dev        = 0; # bit 0
      archive    = 4; # bit 4
      secops     = 5; # internal-only!
      jv_tapeout = 12;
      gpu_infer  = 13;
    };

    roles = {
      eng_base = {
        groups64 = [ "archive" "dev" ];
        acls."/n/fossil/docs" = {
          grant = [ "walk" "read" "stat" "lease_read" ];
        };
      };

      silicon_eng = {
        includes = [ "eng_base" ]; # stacked parent
        groups64 = [ "jv_tapeout" "gpu_infer" ];
        acls = {
          "/n/fossil/jv-tapeout" = {
            grant = [ "walk" "read" "write" "create" "stat" "lease_read" "lease_write" ];
          };
          "/n/fossil/jv-tapeout/frozen-gds" = {
            # child narrowing inherited write
            narrow = [ "write" "create" ];
          };
          "svc://gpu:compute" = {
            grant = [ "walk" "read" "write" "exec" "stream" ];
          };
        };
      };

      tapeout_lead = {
        includes = [ "silicon_eng" ];
        acls."/n/fossil/jv-tapeout/release-signoff" = {
          replaceParentScope = true;
          grant = [ "walk" "read" "append" "create" "remove" "stat" "wstat" "lease_read" ];
        };
      };

      legal_freeze_hold = {
        acls."/n/fossil/jv-tapeout" = {
          guardrailDeny = [ "write" "append" "create" "remove" "wstat" "lease_write" ];
        };
      };
    };

    roadsProviders = {
      "litho-jv.roads" = {
        slot = 1;
        enabled = true;
        allowedGroups64Ceiling = [ "jv_tapeout" "gpu_infer" "archive" ];
        allowedPermCeiling = [
          "walk" "read" "write" "create" "stat"
          "exec" "stream" "lease_read" "lease_write"
        ];
      };
    };

    # Active role memberships (no cert churn!)
    memberships = {
      silicon_eng = [
        "local:1001"          # larry
        "local:1002"          # curly
        "litho-jv.roads:4011" # external foundry engineer
      ];
      tapeout_lead = [ "local:1003" ];
      legal_freeze_hold = [ "local:1001" ];
    };

    principalOverrides = {
      "local:1002" = {
        acls."/n/fossil/jv-tapeout/release-signoff" = {
          allow = [ "walk" "read" "stat" ];
        };
      };
      "litho-jv.roads:4011" = {
        acls."svc://gpu:compute" = {
          deny = [ "exec" "stream" ];
        };
      };
    };
  };
}
"#;

fn scope_id(ir: &domctl::rbac_compile::CompiledPolicyIr, path: &str) -> u16 {
    let wanted = normalize_scope_path(path);
    ir.scopes
        .iter()
        .find(|scope| scope.canon_path == wanted)
        .unwrap_or_else(|| panic!("scope {wanted} not compiled"))
        .scope_id
}

fn principal(
    ir: &domctl::rbac_compile::CompiledPolicyIr,
    slot: u16,
    uid: u32,
) -> &domctl::rbac_compile::CompiledPrincipalIr {
    ir.principals
        .iter()
        .find(|principal| principal.provider_slot == slot && principal.principal_uid == uid)
        .expect("principal")
}

fn sign(ir: &domctl::rbac_compile::CompiledPolicyIr, seed: &[u8; 32], seq: u64) -> Vec<u8> {
    encode_signed_rbac_policy(
        &DalekEd25519,
        seed,
        ir,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 5,
            min_valid_epoch: 1,
        },
    )
    .expect("encode")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "r9-rbac-gate-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn domctl_rbac_rowan_cst_mutation_preserves_nix_comments_and_bumps_policy_seq() {
    let edits = vec![
        RbacMutation::RoleMembership {
            role: "legal_freeze_hold".into(),
            principal: "local:1001".into(),
            op: ListEdit::AddUnique,
        },
        RbacMutation::RoleAclPerms {
            role: "silicon_eng".into(),
            scope: "/n/fossil/jv-tapeout/sim-logs".into(),
            field: RoleAclField::Grant,
            perms: vec!["walk".into(), "read".into(), "append".into()],
            op: ListEdit::AddUnique,
        },
        RbacMutation::UserDirectAcl {
            principal: "litho-jv.roads:4011".into(),
            scope: "svc://gpu:compute".into(),
            is_deny: true,
            perms: vec!["exec".into(), "stream".into()],
            op: ListEdit::AddUnique,
        },
    ];
    let mutated = apply_mutations_lossless(SAMPLE_RBAC_NIX, &edits).expect("CST splice");
    for comment in [
        "# Top-level operator header comment — MUST survive every CST edit!",
        "# 64-bit group bit projections",
        "# internal-only!",
        "# stacked parent",
        "# child narrowing inherited write",
        "# Active role memberships (no cert churn!)",
        "# larry",
        "# curly",
        "# external foundry engineer",
    ] {
        assert!(mutated.contains(comment), "lost comment: {comment}");
    }

    let ir1 = compile_nix_to_ir("acme.r9", &mutated, None).expect("compile seq 1");
    let seed = [0x42u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let bin1 = sign(&ir1, &seed, 1);
    let snap1 =
        decode_and_verify_rbac_policy(&DalekEd25519, &bin1, &ir1.domain_hash, 1, |_| Some(pubkey))
            .expect("decode seq 1");

    let larry = snap1
        .principals
        .iter()
        .find(|principal| principal.provider_slot == 0 && principal.principal_uid == 1001)
        .unwrap();
    let jv_sid = scope_id(&ir1, "/n/fossil/jv-tapeout");
    let larry_jv = snap1.eval_principal_perm(larry, jv_sid);
    assert!(larry_jv.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(!larry_jv.contains(PermMask::WRITE));

    let federated = snap1
        .principals
        .iter()
        .find(|principal| principal.provider_slot == 1 && principal.principal_uid == 4011)
        .unwrap();
    assert_ne!(federated.mapped_local_uid & 0x8000_0000, 0);
    assert_eq!(federated.projected_groups64 & (1u64 << 5), 0);

    let gpu_sid = scope_id(&ir1, "svc://gpu:compute");
    let federated_gpu = snap1.eval_principal_perm(federated, gpu_sid);
    assert!(federated_gpu.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert!(!federated_gpu.contains(PermMask::EXEC));
    assert!(!federated_gpu.contains(PermMask::STREAM));

    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(&mutated, &drop_edit).expect("drop member");
    let ir2 = compile_nix_to_ir("acme.r9", &nix2, Some(&snap1)).expect("compile seq 2");
    let jv_v2 = ir2.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let root_v2 = ir2.scopes.iter().find(|scope| scope.canon_path == "/").unwrap();
    assert_eq!(jv_v2.stateless_epoch, 2);
    assert_eq!(root_v2.stateless_epoch, 1);

    let rollback =
        decode_and_verify_rbac_policy(&DalekEd25519, &bin1, &ir1.domain_hash, 2, |_| Some(pubkey));
    assert!(rollback.is_err());
}

#[test]
fn domctl_rbac_atomic_publish_bumps_seq_and_keeps_comments() {
    let dir = temp_dir("publish");
    let nix_path = dir.join("rbac.nix");
    let key_path = dir.join("da.sign");
    let policy_path = dir.join("rbac.policy");
    fs::write(&nix_path, SAMPLE_RBAC_NIX).unwrap();
    let seed = [0x42u8; 32];
    fs::write(&key_path, format!("{}\n", domctl::hex_encode(&seed))).unwrap();

    let common = vec![
        "--nix".to_string(),
        nix_path.display().to_string(),
        "--out".to_string(),
        policy_path.display().to_string(),
        "--key".to_string(),
        key_path.display().to_string(),
        "--dom".to_string(),
        "acme.r9".to_string(),
    ];

    let mut first = vec![
        "member-add".to_string(),
        "--role".to_string(),
        "legal_freeze_hold".to_string(),
        "--principal".to_string(),
        "local:1002".to_string(),
    ];
    first.extend(common.clone());
    run_rbac_cli(&first).expect("first publish");

    let mutated = fs::read_to_string(&nix_path).unwrap();
    assert!(mutated.contains("# Top-level operator header comment"));
    assert!(mutated.contains("\"local:1002\""));

    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let first_policy = fs::read(&policy_path).unwrap();
    let first_snap = decode_and_verify_rbac_policy(
        &DalekEd25519,
        &first_policy,
        &crypto::cert::hash_auth_domain("acme.r9"),
        1,
        |_| Some(pubkey),
    )
    .expect("decode first");
    assert_eq!(first_snap.header.policy_seq, 1);

    let mut second = vec![
        "role-grant".to_string(),
        "--role".to_string(),
        "silicon_eng".to_string(),
        "--scope".to_string(),
        "/n/fossil/jv-tapeout/sim-logs".to_string(),
        "--perms".to_string(),
        "walk,read,append,create".to_string(),
    ];
    second.extend(common);
    run_rbac_cli(&second).expect("second publish");

    let second_policy = fs::read(&policy_path).unwrap();
    let second_snap = decode_and_verify_rbac_policy(
        &DalekEd25519,
        &second_policy,
        &crypto::cert::hash_auth_domain("acme.r9"),
        2,
        |_| Some(pubkey),
    )
    .expect("decode second");
    assert_eq!(second_snap.header.policy_seq, 2);
    assert!(
        second_snap.scopes.iter().any(|scope| scope.canon_path == "/n/fossil/jv-tapeout/sim-logs")
    );
    assert!(fs::read_to_string(&nix_path).unwrap().contains("# Top-level operator header comment"));
}

#[test]
fn rbac_dag_compiler_rejects_cyclic_role_includes() {
    let cyclic = r#"
    { mesh.rbac.roles = {
        alpha = { includes = [ "gamma" ]; };
        beta  = { includes = [ "alpha" ]; };
        gamma = { includes = [ "beta" ]; };
    }; }
    "#;
    let error = compile_nix_to_ir("acme.r9", cyclic, None).unwrap_err();
    assert!(matches!(error, CompileError::CyclicRoleHierarchy(_)));
}

#[test]
fn rbac_stacked_inheritance_folds_grant_narrow_and_guardrail_deny() {
    let ir = compile_nix_to_ir("acme.r9", SAMPLE_RBAC_NIX, None).unwrap();
    let snap = domctl::rbac_wire::DecodedPolicySnapshot::from_ir(&ir);
    let larry = principal(&ir, 0, 1001);
    let jv = scope_id(&ir, "/n/fossil/jv-tapeout");
    let frozen = scope_id(&ir, "/n/fossil/jv-tapeout/frozen-gds");

    let jv_perm = snap.eval_principal_perm(larry, jv);
    assert!(jv_perm.contains(PermMask::READ));
    assert!(!jv_perm.contains(PermMask::WRITE));
    assert!(!jv_perm.contains(PermMask::APPEND));

    let frozen_perm = snap.eval_principal_perm(larry, frozen);
    assert!(frozen_perm.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(!frozen_perm.contains(PermMask::WRITE));
    assert!(!frozen_perm.contains(PermMask::CREATE));

    let lead = principal(&ir, 0, 1003);
    let signoff = scope_id(&ir, "/n/fossil/jv-tapeout/release-signoff");
    let signoff_perm = snap.eval_principal_perm(lead, signoff);
    assert!(signoff_perm.contains(PermMask::WALK.union(PermMask::READ)));
    // `replaceParentScope` means the signoff permit is exactly its grant.
    assert!(signoff_perm.contains(PermMask::WSTAT));
}

#[test]
fn rbac_precedence_user_allow_user_deny_and_provider_ceiling() {
    let ir = compile_nix_to_ir("acme.r9", SAMPLE_RBAC_NIX, None).unwrap();
    let snap = domctl::rbac_wire::DecodedPolicySnapshot::from_ir(&ir);

    let curly = principal(&ir, 0, 1002);
    let signoff = scope_id(&ir, "/n/fossil/jv-tapeout/release-signoff");
    let curly_signoff = snap.eval_principal_perm(curly, signoff);
    assert!(curly_signoff.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::STAT)));

    let federated = principal(&ir, 1, 4011);
    let gpu = scope_id(&ir, "svc://gpu:compute");
    let federated_gpu = snap.eval_principal_perm(federated, gpu);
    assert!(federated_gpu.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert!(!federated_gpu.contains(PermMask::EXEC));
    assert!(!federated_gpu.contains(PermMask::STREAM));

    // A direct user allow cannot escape the provider's ceiling: `remove` is
    // absent from `allowedPermCeiling`, and `exec` is present there.
    let ceiling_policy = r#"
    {
      mesh.rbac = {
        groups64 = { dev = 0; };
        roles = { r = { acls."/svc" = { grant = [ "walk" "remove" "exec" ]; }; }; };
        roadsProviders."fed.roads" = {
          slot = 1;
          allowedPermCeiling = [ "walk" "read" "exec" ];
        };
        memberships = { r = [ "fed.roads:7" ]; };
        principalOverrides."fed.roads:7" = {
          acls."/svc" = { allow = [ "write" "remove" ]; };
        };
      };
    }
    "#;
    let ceiling_ir = compile_nix_to_ir("acme.r9", ceiling_policy, None).unwrap();
    let ceiling_snap = domctl::rbac_wire::DecodedPolicySnapshot::from_ir(&ceiling_ir);
    let fed = principal(&ceiling_ir, 1, 7);
    let svc = scope_id(&ceiling_ir, "/svc");
    let perm = ceiling_snap.eval_principal_perm(fed, svc);
    assert!(perm.contains(PermMask::EXEC));
    assert!(!perm.contains(PermMask::REMOVE));
    assert!(!perm.contains(PermMask::WRITE));
}

#[test]
fn rbac_live_member_drop_fences_open_stateful_handle_and_purges_qtleased_cache() {
    let ir1 = compile_nix_to_ir("acme.r9", SAMPLE_RBAC_NIX, None).unwrap();
    let seed = [0x42u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let bin1 = sign(&ir1, &seed, 1);
    let snap1 =
        decode_and_verify_rbac_policy(&DalekEd25519, &bin1, &ir1.domain_hash, 1, |_| Some(pubkey))
            .unwrap();

    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(SAMPLE_RBAC_NIX, &drop_edit).unwrap();
    let ir2 = compile_nix_to_ir("acme.r9", &nix2, Some(&snap1)).unwrap();
    let bin2 = sign(&ir2, &seed, 2);
    let snap2 =
        decode_and_verify_rbac_policy(&DalekEd25519, &bin2, &ir2.domain_hash, 2, |_| Some(pubkey))
            .unwrap();

    let mut old_policy = snap1.to_decoded_policy();
    old_policy.header.policy_seq = 1;
    let mut new_policy = snap2.to_decoded_policy();
    new_policy.header.policy_seq = 2;
    let jv = scope_id(&ir1, "/n/fossil/jv-tapeout");
    let new_index = PolicyScopeIndex::new(&new_policy);

    let federated_ctx = new_policy.resolve_principal(1, 4011, 0).unwrap();
    let mut federated_handle = HandlePermit::new(jv, PermMask::READ.union(PermMask::WRITE), 1);
    assert_eq!(federated_handle.check(&federated_ctx, &new_index, 2), HandleCheck::Denied);

    let sibling_ctx = new_policy.resolve_principal(0, 1002, 0).unwrap();
    let mut sibling_handle = HandlePermit::new(jv, PermMask::READ.union(PermMask::WRITE), 1);
    assert_eq!(sibling_handle.check(&sibling_ctx, &new_index, 2), HandleCheck::Revalidated);

    let holders = [
        LeaseHolder {
            client_id: 77,
            provider_slot: 1,
            principal_uid: 4011,
            mode: LeaseMode::SharedRead,
        },
        LeaseHolder {
            client_id: 78,
            provider_slot: 0,
            principal_uid: 1002,
            mode: LeaseMode::SharedRead,
        },
    ];
    let revoked = lease_clients_to_revoke(&old_policy, &new_policy, jv, &holders);
    assert_eq!(revoked, vec![77]);
}

#[test]
fn rbac_stateless_cap_scope_epoch_bump_revokes_immutable_subtree_only() {
    let ir1 = compile_nix_to_ir("acme.r9", SAMPLE_RBAC_NIX, None).unwrap();
    let seed = [0x42u8; 32];
    let pubkey = DalekEd25519.pubkey_from_seed(&seed);
    let bin1 = sign(&ir1, &seed, 1);
    let snap1 =
        decode_and_verify_rbac_policy(&DalekEd25519, &bin1, &ir1.domain_hash, 1, |_| Some(pubkey))
            .unwrap();

    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(SAMPLE_RBAC_NIX, &drop_edit).unwrap();
    let ir2 = compile_nix_to_ir("acme.r9", &nix2, Some(&snap1)).unwrap();

    let old_jv =
        ir1.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let new_jv =
        ir2.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let new_root = ir2.scopes.iter().find(|scope| scope.canon_path == "/").unwrap();
    assert!(new_jv.stateless_epoch > old_jv.stateless_epoch);
    assert_eq!(new_root.stateless_epoch, 1);

    let old_policy = snap1.to_decoded_policy();
    let mut new_policy = old_policy.clone();
    new_policy.header.policy_seq = 2;
    new_policy.scopes = ir2.scopes.clone();

    assert!(stateless_cap_epoch_current(
        &old_policy,
        old_jv.scope_id as u32,
        old_jv.stateless_epoch
    ));
    assert!(!stateless_cap_epoch_current(
        &new_policy,
        old_jv.scope_id as u32,
        old_jv.stateless_epoch
    ));
    assert!(stateless_cap_epoch_current(&new_policy, 0, new_root.stateless_epoch));
}
