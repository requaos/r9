//! Canonical RBAC fixture and schema parity checks shared with the host gate.

#![forbid(unsafe_code)]

use r9_nixcfg::{
    MemoryLoader, StdFsLoader, emit_configuration_nix, evaluate_node_config,
};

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
fn rbac_fixture_is_canonical_on_both_architectures() {
    let root = nixcfg_parity::repo_root();
    let fixture = root.join("gates/nixcfg/fixtures/valid-mesh-rbac-quotas.nix");
    for arch in ["x86_64", "aarch64"] {
        let evaluated =
            evaluate_node_config(&StdFsLoader, fixture.to_str().unwrap(), arch).unwrap();
        assert_eq!(evaluated.spec.rbac.policy_seq, "18446744073709551615");
        let json = evaluated.spec.to_canonical_json();
        assert!(json.contains("\"policySeq\":\"18446744073709551615\""));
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
        assert!(json.contains("\"mappings\":{\"0\":\"18446744073709551615\",\"4011\":\"9007199254740993\"}"));
        let emitted = emit_configuration_nix(&evaluated.spec);
        assert!(emitted.contains("policySeq = \"18446744073709551615\";"));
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
fn rbac_schema_rejects_retired_nix_selectors() {
    for extra in [
        r#"mesh.rbac.groups64 = { dev = 0; };"#,
        r#"mesh.rbac.roles.dev.groups64 = [ "dev" ];"#,
        r#"mesh.rbac.federation.providers."x.roads".allowedGroups64Ceiling = [ "dev" ];"#,
        r#"mesh.rbac.federation.providers."x.roads".claimRoleMap = { "16" = [ "dev" ]; };"#,
        r#"mesh.rbac.policySeq = 42;"#,
        r#"mesh.rbac.groupCeiling = [ "01" ];"#,
        r#"mesh.rbac.groupClaims.dev = { role = "dev"; required = [ "01" ]; };"#,
        r#"mesh.rbac.principalOverrides."local:4294967296" = { mappedUid = "01"; };"#,
    ] {
        let err = eval_inline(extra).expect_err("retired RBAC config must be rejected");
        assert_eq!(err.schema_code(), Some("E_RBAC_QUOTA"), "{extra}: {err}");
    }
}

#[test]
fn rbac_schema_tracks_full_width_sequence_and_uid_strings() {
    let generation = eval_inline(
        r#"
        mesh.rbac = {
          policySeq = "9007199254740993";
          roles.dev = { groups = [ "dev" "4294967297" ]; };
          principalOverrides."local:18446744073709551615" = "unlimited";
        };
        "#,
    )
    .unwrap();
    assert_eq!(generation.spec.rbac.policy_seq, "9007199254740993");
    let json = generation.spec.to_canonical_json();
    assert!(json.contains("\"policySeq\":\"9007199254740993\""));
    assert!(json.contains("\"local:18446744073709551615\":\"unlimited\""));
}
