//! Canonical unified RBAC verification gates, host-runnable via
//! `cargo test --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::hash_auth_domain;
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid,
};
use r9_rbac::membership::writer::IdSet64;
use r9_rbac::{
    DecodedPolicy, HandleCheck, HandlePermit, LeaseHolder, LeaseMode, PermMask,
    PolicyScopeIndex, RbacError, SigningParams, decode_and_verify, encode_signed_policy,
    lease_clients_to_revoke, stateless_cap_epoch_current,
};

use domctl::rbac_cmd::run_rbac_cli;
use domctl::rbac_compile::{
    CompileError, CompiledPolicyIr, compile_nix_to_ir_with_directory, normalize_scope_path,
};
use domctl::rbac_cst::{ListEdit, RbacMutation, RoleAclField, apply_mutations_lossless};

const DOMAIN: &str = "acme.r9";
const SEED: [u8; 32] = [0x42; 32];
const ISSUER: [u8; 16] = [0x42; 16];
const WIDE_UID: u64 = 9_007_199_254_740_993;
const USERS: &[u8] = b"1001:larry::\n1002:curly::\n1003:moe::\n9007199254740993:foundry::\ng64:dev::\ng65:archive::\ng66:jv_tapeout::\ng67:gpu_infer::\ng68:secops::\ng4294967297:import::\n";

const SAMPLE_RBAC_NIX: &str = r#"# Top-level operator header comment — MUST survive every CST edit!
{ config, lib, ... }:
{
  networking.domain = "acme.r9";
  mesh.rbac = {
    roles = {
      eng_base = {
        groups = [ "archive" "dev" ];
        acls."/n/fossil/docs" = {
          grant = [ "walk" "read" "stat" "lease_read" ];
        };
      };

      silicon_eng = {
        includes = [ "eng_base" ]; # stacked parent
        groups = [ "jv_tapeout" "gpu_infer" "secops" ];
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
        groupCeiling = [ "jv_tapeout" "gpu_infer" "archive" ];
        allowedPermCeiling = [
          "walk" "read" "write" "create" "stat"
          "exec" "stream" "lease_read" "lease_write"
        ];
        mappings = { "4011" = "9007199254740993"; };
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

fn root_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    }
}

fn directory_for(body: &'static [u8], seed: &[u8; 32]) -> VerifiedDirectory<'static> {
    let signature = directory::sign(&root_pin(), 1, body, seed).unwrap();
    VerifiedDirectory::verify(&signature, body, &root_pin(), 1).unwrap()
}

fn directory() -> VerifiedDirectory<'static> {
    directory_for(USERS, &SEED)
}

fn scope_id(ir: &CompiledPolicyIr, path: &str) -> u16 {
    let wanted = normalize_scope_path(path);
    ir.scopes
        .iter()
        .find(|scope| scope.canon_path == wanted)
        .unwrap_or_else(|| panic!("scope {wanted} not compiled"))
        .scope_id
}

fn principal(ir: &CompiledPolicyIr, slot: u16, uid: u64) -> &domctl::rbac_compile::CompiledPrincipalIr {
    ir.principals
        .iter()
        .find(|principal| {
            principal.provider_slot == slot && principal.uid == Uid::new(uid).unwrap()
        })
        .expect("principal")
}

fn sign(ir: &CompiledPolicyIr, seed: &[u8; 32], seq: u64) -> Vec<u8> {
    let directory = directory_for(USERS, seed);
    let tables = ir.policy_tables();
    encode_signed_policy(
        &DalekEd25519,
        seed,
        &tables,
        &directory,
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

fn decode(image: &[u8], seed: &[u8; 32], min_seq: u64, epoch: u16) -> Result<DecodedPolicy, RbacError> {
    let directory = directory_for(USERS, seed);
    decode_and_verify(
        &DalekEd25519,
        image,
        &hash_auth_domain(DOMAIN),
        min_seq,
        epoch,
        &root_pin(),
        &directory,
    )
}

fn compile(src: &str, prev: Option<&DecodedPolicy>) -> CompiledPolicyIr {
    let directory = directory();
    compile_nix_to_ir_with_directory(DOMAIN, src, prev, Some(&directory)).expect("compile")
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
        "# stacked parent",
        "# child narrowing inherited write",
        "# Active role memberships (no cert churn!)",
        "# larry",
        "# curly",
        "# external foundry engineer",
    ] {
        assert!(mutated.contains(comment), "lost comment: {comment}");
    }

    let ir1 = compile(&mutated, None);
    let seed = SEED;
    let bin1 = sign(&ir1, &seed, 1);
    let snap1 = decode(&bin1, &seed, 1, 5).expect("decode seq 1");

    let larry = snap1
        .principals
        .iter()
        .find(|principal| {
            principal.provider_slot == 0 && principal.uid == Uid::new(1001).unwrap()
        })
        .unwrap();
    let jv_sid = scope_id(&ir1, "/n/fossil/jv-tapeout");
    let larry_jv = snap1.eval_principal_perm(larry, jv_sid);
    assert!(larry_jv.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(!larry_jv.contains(PermMask::WRITE));
    assert!(larry.projected_groups.contains(68));

    let federated = snap1
        .principals
        .iter()
        .find(|principal| {
            principal.provider_slot == 1 && principal.uid == Uid::new(4011).unwrap()
        })
        .unwrap();
    assert_eq!(federated.mapped_uid, Uid::new(WIDE_UID).unwrap());
    assert!(federated.projected_groups.contains(65));
    assert!(federated.projected_groups.contains(66));
    assert!(federated.projected_groups.contains(67));
    assert!(!federated.projected_groups.contains(68));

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
    let ir2 = compile(&nix2, Some(&snap1));
    let jv_v2 = ir2.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let root_v2 = ir2.scopes.iter().find(|scope| scope.canon_path == "/").unwrap();
    assert_eq!(jv_v2.stateless_epoch, 2);
    assert_eq!(root_v2.stateless_epoch, 1);

    let rollback = decode(&bin1, &seed, 2, 5);
    assert!(rollback.is_err());
}

#[test]
fn domctl_rbac_atomic_publish_bumps_seq_and_keeps_comments() {
    let dir = temp_dir("publish");
    let nix_path = dir.join("rbac.nix");
    let key_path = dir.join("da.sign");
    let users_path = dir.join("users");
    let sig_path = dir.join("users.sig");
    let policy_path = dir.join("rbac.policy");
    fs::write(&nix_path, SAMPLE_RBAC_NIX).unwrap();
    fs::write(&key_path, format!("{}\n", domctl::hex_encode(&SEED))).unwrap();
    fs::write(&users_path, USERS).unwrap();
    fs::write(&sig_path, directory::sign(&root_pin(), 1, USERS, &SEED).unwrap()).unwrap();

    let common = vec![
        "--nix".to_string(),
        nix_path.display().to_string(),
        "--out".to_string(),
        policy_path.display().to_string(),
        "--key".to_string(),
        key_path.display().to_string(),
        "--users".to_string(),
        users_path.display().to_string(),
        "--users-sig".to_string(),
        sig_path.display().to_string(),
        "--issuer".to_string(),
        domctl::hex_encode(&ISSUER),
        "--dom".to_string(),
        DOMAIN.to_string(),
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

    let first_policy = fs::read(&policy_path).unwrap();
    let first_snap = decode(&first_policy, &SEED, 1, 1).expect("decode first");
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
    let second_snap = decode(&second_policy, &SEED, 2, 1).expect("decode second");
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
    let error = compile_nix_to_ir_with_directory(DOMAIN, cyclic, None, None).unwrap_err();
    assert!(matches!(error, CompileError::CyclicRoleHierarchy(_)));
}

#[test]
fn rbac_stacked_inheritance_folds_grant_narrow_and_guardrail_deny() {
    let ir = compile(SAMPLE_RBAC_NIX, None);
    let larry = principal(&ir, 0, 1001);
    let jv = scope_id(&ir, "/n/fossil/jv-tapeout");
    let frozen = scope_id(&ir, "/n/fossil/jv-tapeout/frozen-gds");

    let jv_perm = ir_eval_perm(&ir, larry, jv);
    assert!(jv_perm.contains(PermMask::READ));
    assert!(!jv_perm.contains(PermMask::WRITE));
    assert!(!jv_perm.contains(PermMask::APPEND));

    let frozen_perm = ir_eval_perm(&ir, larry, frozen);
    assert!(frozen_perm.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(!frozen_perm.contains(PermMask::WRITE));
    assert!(!frozen_perm.contains(PermMask::CREATE));

    let lead = principal(&ir, 0, 1003);
    let signoff = scope_id(&ir, "/n/fossil/jv-tapeout/release-signoff");
    let signoff_perm = ir_eval_perm(&ir, lead, signoff);
    assert!(signoff_perm.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(signoff_perm.contains(PermMask::WSTAT));
}

fn ir_eval_perm(
    ir: &CompiledPolicyIr,
    principal: &domctl::rbac_compile::CompiledPrincipalIr,
    scope_id: u16,
) -> PermMask {
    let ceiling = ir
        .providers
        .iter()
        .find(|provider| provider.provider_slot == principal.provider_slot)
        .map_or(PermMask::EMPTY, |provider| {
            if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY }
        });
    let mut allow = PermMask::EMPTY;
    let mut guard = PermMask::EMPTY;
    for &role_id in &principal.active_roles {
        if let Some(rule) = ir
            .scope_role_rules
            .iter()
            .find(|rule| rule.scope_id == scope_id && rule.role_id == role_id)
        {
            allow = allow.union(rule.allow);
            guard = guard.union(rule.guard_deny);
        }
    }
    let net = allow.difference(guard);
    let mut ov_allow = PermMask::EMPTY;
    let mut ov_deny = PermMask::EMPTY;
    for ov in &principal.overrides {
        if ov.scope_id == scope_id {
            ov_allow = ov_allow.union(ov.allow);
            ov_deny = ov_deny.union(ov.deny);
        }
    }
    net.union(ov_allow).difference(ov_deny).intersect(ceiling)
}

#[test]
fn rbac_precedence_user_allow_user_deny_and_provider_ceiling() {
    let ir = compile(SAMPLE_RBAC_NIX, None);

    let curly = principal(&ir, 0, 1002);
    let signoff = scope_id(&ir, "/n/fossil/jv-tapeout/release-signoff");
    let curly_signoff = ir_eval_perm(&ir, curly, signoff);
    assert!(curly_signoff.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::STAT)));

    let federated = principal(&ir, 1, 4011);
    let gpu = scope_id(&ir, "svc://gpu:compute");
    let federated_gpu = ir_eval_perm(&ir, federated, gpu);
    assert!(federated_gpu.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert!(!federated_gpu.contains(PermMask::EXEC));
    assert!(!federated_gpu.contains(PermMask::STREAM));

    let ceiling_policy = r#"
    {
      mesh.rbac = {
        roles = { r = { acls."/svc" = { grant = [ "walk" "remove" "exec" ]; }; }; };
        federation.providers."fed.roads" = {
          slot = 1;
          allowedPermCeiling = [ "walk" "read" "exec" ];
          mappings = { "7" = "1002"; };
        };
        memberships = { r = [ "fed.roads:7" ]; };
        principalOverrides."fed.roads:7" = {
          acls."/svc" = { allow = [ "write" "remove" ]; };
        };
      };
    }
    "#;
    let ceiling_ir = compile(ceiling_policy, None);
    let fed = principal(&ceiling_ir, 1, 7);
    let svc = scope_id(&ceiling_ir, "/svc");
    let perm = ir_eval_perm(&ceiling_ir, fed, svc);
    assert!(perm.contains(PermMask::EXEC));
    assert!(!perm.contains(PermMask::REMOVE));
    assert!(!perm.contains(PermMask::WRITE));
}

#[test]
fn rbac_group_claims_resolve_directory_labels_and_projection() {
    let config = r#"
    { mesh.rbac = {
        roles = {
          importer = { acls."/" = { grant = [ "walk" "read" "stat" ]; }; };
        };
        federation.providers."fed.roads" = {
          slot = 1;
          enabled = true;
          groupCeiling = [ "import" "archive" ];
          allowedPermCeiling = [ "walk" "read" "stat" ];
          groupClaims = {
            "import" = { role = "importer"; required = [ "archive" ]; };
          };
          projections = { "900" = "import"; "64" = "archive"; };
          mappings = { "7" = "1002"; };
        };
        principalOverrides."fed.roads:7" = { };
      };
    }
    "#;
    let ir = compile(config, None);
    assert_eq!(ir.claims.len(), 1);
    assert_eq!(ir.claims[0].gid.0, 4_294_967_297);
    assert_eq!(ir.projections.len(), 2);
    let image = sign(&ir, &SEED, 1);
    let policy = decode(&image, &SEED, 1, 5).unwrap();
    let root_scope = policy.scope_by_path("/").unwrap().scope_id;
    let granted = IdSet64::from_sorted_unique(&[64, 900]).unwrap();
    let ctx = policy
        .resolve_principal(1, Uid::new(7).unwrap(), &granted)
        .unwrap();
    assert!(ctx.active_roles().contains(&0));
    let eff = policy.effective_permission(&ctx, root_scope).unwrap();
    assert!(eff.perm_mask.contains(PermMask::READ));
}

#[test]
fn rbac_live_member_drop_fences_open_stateful_handle_and_purges_qtleased_cache() {
    let ir1 = compile(SAMPLE_RBAC_NIX, None);
    let bin1 = sign(&ir1, &SEED, 1);
    let snap1 = decode(&bin1, &SEED, 1, 5).unwrap();

    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(SAMPLE_RBAC_NIX, &drop_edit).unwrap();
    let ir2 = compile(&nix2, Some(&snap1));
    let bin2 = sign(&ir2, &SEED, 2);
    let snap2 = decode(&bin2, &SEED, 2, 5).unwrap();

    let old_policy = snap1;
    let new_policy = snap2;
    let jv = scope_id(&ir1, "/n/fossil/jv-tapeout");
    let new_index = PolicyScopeIndex::new(&new_policy);
    let empty = IdSet64::new();

    let federated_ctx = new_policy.resolve_principal(1, Uid::new(4011).unwrap(), &empty).unwrap();
    let mut federated_handle = HandlePermit::new(jv, PermMask::READ.union(PermMask::WRITE), 1);
    assert_eq!(federated_handle.check(&federated_ctx, &new_index, 2), HandleCheck::Denied);

    let sibling_ctx = new_policy.resolve_principal(0, Uid::new(1002).unwrap(), &empty).unwrap();
    let mut sibling_handle = HandlePermit::new(jv, PermMask::READ.union(PermMask::WRITE), 1);
    assert_eq!(sibling_handle.check(&sibling_ctx, &new_index, 2), HandleCheck::Revalidated);

    let holders = [
        LeaseHolder {
            client_id: 77,
            provider_slot: 1,
            uid: Uid::new(4011).unwrap(),
            mode: LeaseMode::SharedRead,
        },
        LeaseHolder {
            client_id: 78,
            provider_slot: 0,
            uid: Uid::new(1002).unwrap(),
            mode: LeaseMode::SharedRead,
        },
    ];
    let revoked = lease_clients_to_revoke(&old_policy, &new_policy, jv, &holders);
    assert_eq!(revoked, vec![77]);
}

#[test]
fn rbac_stateless_cap_scope_epoch_bump_revokes_immutable_subtree_only() {
    let ir1 = compile(SAMPLE_RBAC_NIX, None);
    let bin1 = sign(&ir1, &SEED, 1);
    let snap1 = decode(&bin1, &SEED, 1, 5).unwrap();

    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(SAMPLE_RBAC_NIX, &drop_edit).unwrap();
    let ir2 = compile(&nix2, Some(&snap1));

    let old_jv =
        ir1.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let new_jv =
        ir2.scopes.iter().find(|scope| scope.canon_path == "/n/fossil/jv-tapeout").unwrap();
    let new_root = ir2.scopes.iter().find(|scope| scope.canon_path == "/").unwrap();
    assert!(new_jv.stateless_epoch > old_jv.stateless_epoch);
    assert_eq!(new_root.stateless_epoch, 1);

    let old_policy = snap1;
    let mut new_policy = old_policy.clone();
    new_policy.header.policy_seq = 2;
    new_policy.scopes = ir2.scopes.clone();
    let domain = Domain::from_name(DOMAIN);

    assert!(stateless_cap_epoch_current(
        &old_policy,
        domain,
        old_jv.scope_id,
        old_jv.stateless_epoch
    ));
    assert!(!stateless_cap_epoch_current(
        &new_policy,
        domain,
        old_jv.scope_id,
        old_jv.stateless_epoch
    ));
    assert!(stateless_cap_epoch_current(&new_policy, domain, 0, new_root.stateless_epoch));
}

#[test]
fn rbac_compiler_rejects_retired_nix_keys_and_noncanonical_identifiers() {
    let directory = directory();
    for (config, expected) in [
        (
            r#"{ mesh.rbac.groups64 = { dev = 0; }; }"#,
            "groups64",
        ),
        (
            r#"{ mesh.rbac.roles.r.groups64 = [ "dev" ]; }"#,
            "groups64",
        ),
        (
            r#"{ mesh.rbac.roadsProviders."fed.roads".allowedGroups64Ceiling = [ "dev" ]; }"#,
            "allowedGroups64Ceiling",
        ),
        (
            r#"{ mesh.rbac.roadsProviders."fed.roads".claimRoleMap = { "16" = [ "r" ]; }; }"#,
            "claimRoleMap",
        ),
        (
            r#"{ mesh.rbac.policySeq = 42; }"#,
            "policySeq",
        ),
    ] {
        let error = compile_nix_to_ir_with_directory(DOMAIN, config, None, Some(&directory))
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }

    // Labels resolve only through verified directory group rows, never user rows.
    let user_import = r#"{ mesh.rbac = {
        roles.r = { groups = [ "import" ]; acls."/" = { grant = [ "read" ]; }; };
    }; }"#;
    assert!(compile_nix_to_ir_with_directory(DOMAIN, user_import, None, None).is_err());

    let bad_uid = r#"{ mesh.rbac = {
        roles.r = { acls."/" = { grant = [ "walk" ]; }; };
        memberships.r = [ "local:0001" ];
    }; }"#;
    assert!(matches!(
        compile_nix_to_ir_with_directory(DOMAIN, bad_uid, None, Some(&directory)),
        Err(CompileError::InvalidPrincipalSpec(_))
    ));

    let missing_map = r#"{ mesh.rbac = {
        roles.r = { acls."/" = { grant = [ "walk" ]; }; };
        federation.providers."fed.roads" = { slot = 1; allowedPermCeiling = [ "walk" ]; };
        memberships.r = [ "fed.roads:7" ];
    }; }"#;
    assert!(matches!(
        compile_nix_to_ir_with_directory(DOMAIN, missing_map, None, Some(&directory)),
        Err(CompileError::MissingMappedUid(_))
    ));
}
