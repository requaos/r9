//! Canonical unified RBAC configuration shape, projection, emission and rejection.

#![forbid(unsafe_code)]

use std::path::Path;

use r9_nixcfg::{
    MemoryLoader, StdFsLoader, emit_configuration_nix, evaluate_node_config,
};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
}

const BASE: &str = r#"
{ ... }:
{
  networking = { sysname = "rbac01"; domain = "glenda.r9"; };
  mesh.authority = { enable = true; mode = "standalone"; };
  system.stateVersion = "2026.12";
  __EXTRA__
}
"#;

fn eval_inline(extra: &str) -> Result<r9_nixcfg::EvaluatedGeneration, r9_nixcfg::NixCfgError> {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/rbac.nix", &BASE.replace("__EXTRA__", extra));
    evaluate_node_config(&loader, "/cfg/r9/rbac.nix", "x86_64")
}

#[test]
fn canonical_rbac_fixture_uses_directory_group_tokens_and_string_identifiers() {
    let fixture = repo_root().join("gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix");
    for arch in ["x86_64", "aarch64"] {
        let evaluated =
            evaluate_node_config(&StdFsLoader, fixture.to_str().unwrap(), arch).unwrap();
        assert_eq!(evaluated.spec.rbac.policy_seq, "18446744073709551615");
        let json = evaluated.spec.to_canonical_json();
        assert!(json.contains("\"policySeq\":\"18446744073709551615\""));
        assert!(json.contains("\"groups\":[\"dev\",\"import\",\"4294967297\"]"));
        assert!(json.contains("\"groupCeiling\":[\"dev\",\"import\",\"4294967297\"]"));
        assert!(json.contains(
            "\"groupClaims\":{\"4294967297\":{\"required\":[\"import\"],\"role\":\"dev\"}}"
        ));
        assert!(json.contains("\"groupCeiling\":[\"dev\",\"import\"]"));
        assert!(json.contains(
            "\"groupClaims\":{\"import\":{\"required\":[\"dev\"],\"role\":\"dev\"}}"
        ));
        assert!(json.contains(
            "\"principalOverrides\":{\"local:9007199254740993\":\"memberInteractive\"}"
        ));
        let emitted = emit_configuration_nix(&evaluated.spec);
        assert!(emitted.contains("policySeq = \"18446744073709551615\";"));
        assert!(!emitted.contains("groups64"));
        assert!(!emitted.contains("allowedGroups64Ceiling"));
        assert!(!emitted.contains("claimRoleMap"));
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
        loader.insert("/cfg/r9/configuration.nix", &emitted);
        let reparsed =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch).unwrap();
        assert_eq!(
            reparsed.spec.to_canonical_json(),
            evaluated.spec.to_canonical_json()
        );
    }
}

#[test]
fn canonical_rbac_schema_rejects_retired_keys_and_narrow_identifiers() {
    for extra in [
        r#"mesh.rbac.groups64 = { dev = 0; };"#,
        r#"mesh.rbac.roles.dev.groups64 = [ "dev" ];"#,
        r#"mesh.rbac.federation.providers."x.roads".allowedGroups64Ceiling = [ "dev" ];"#,
        r#"mesh.rbac.federation.providers."x.roads".claimRoleMap = { "16" = [ "dev" ]; };"#,
        r#"mesh.rbac.policySeq = 42;"#,
        r#"mesh.rbac.groupCeiling = [ "01" ];"#,
        r#"mesh.rbac.groupClaims.dev = { role = "dev"; required = [ "01" ]; };"#,
        r#"mesh.rbac.principalOverrides."local:0" = "unlimited";"#,
        r#"mesh.rbac.principalOverrides."local:01" = "unlimited";"#,
    ] {
        let err = eval_inline(extra).expect_err("retired or narrow RBAC config must fail");
        assert_eq!(err.schema_code(), Some("E_RBAC_QUOTA"), "{extra}: {err}");
    }
}

#[test]
fn canonical_rbac_schema_accepts_default_and_custom_full_width_quota_configs() {
    let default = eval_inline("").unwrap();
    assert_eq!(default.spec.rbac.policy_seq, "0");
    assert!(default.spec.to_canonical_json().contains("\"policySeq\":\"0\""));
    let custom = eval_inline(
        r#"
        mesh.rbac = {
          policySeq = "4294967297";
          roles.dev = { groups = [ "dev" "4294967297" ]; quota = "member"; };
          quotaProfiles.member = {
            sustainedBps = "10M";
            burstBytes = "1M";
            maxIops = 100;
            maxFids = 16;
            qosClass = "member";
          };
          federation.providers."fed.roads" = {
            slot = 1;
            groupCeiling = [ "dev" "import" ];
            groupClaims.import = { role = "dev"; required = [ "dev" ]; };
            ceilingQuota = "member";
          };
        };
        "#,
    )
    .unwrap();
    assert_eq!(custom.spec.rbac.policy_seq, "4294967297");
    let json = custom.spec.to_canonical_json();
    assert!(json.contains("\"policySeq\":\"4294967297\""));
    assert!(json.contains("\"groups\":[\"dev\",\"4294967297\"]"));
    assert!(json.contains("\"groupCeiling\":[\"dev\",\"import\"]"));
}
