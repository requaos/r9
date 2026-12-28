//! Canonical security, identity-services, migration and full-width user config.

#![forbid(unsafe_code)]

use std::path::Path;

use r9_nixcfg::{
    MemoryLoader, NixCfgError, StdFsLoader, emit_configuration_nix, evaluate_node_config,
};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
}

const REXEC_FULL_BLOCK: &str = r#"
  services.rexec = {
    enable = true;
    listenAddr = "tcp!127.0.0.1!17109";
    service = "rexec";
    dom = "acme.r9";
    user = "rexecsvc";
    uid = "18446744073709551615";
    profile = "rexec-prof";
    rpc = "/mnt/factotum/rpc";
    publication = "/n/dom/acme.r9/publication";
    receipt = "/n/dom/acme.r9/publication/current.ack";
    witness = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    nodeDigest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    epochFloor = 7;
  };
"#;

fn eval_inline(extra: &str) -> Result<r9_nixcfg::EvaluatedGeneration, NixCfgError> {
    let source = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "sec01"; domain = "acme.r9"; }};
          mesh.authority = {{ enable = true; mode = "standalone"; }};
          system.stateVersion = "2026.12";
          {extra}
        }}
        "#
    );
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/security.nix", &source);
    evaluate_node_config(&loader, "/cfg/r9/security.nix", "x86_64")
}

#[test]
fn rejects_removed_version_selectors_and_group_mask_registry() {
    for (extra, attr_path) in [
        (r#"security.factotum.vaultVersion = "v2";"#, "security.factotum.vaultVersion"),
        (r#"security.factotum.noiseIkV2.enable = true;"#, "security.factotum.noiseIkV2"),
        (r#"services.enrollsrv.offlineV2.enable = true;"#, "services.enrollsrv.offlineV2"),
        (
            r#"services.cpu.migration.allowV3Principal = true;"#,
            "services.cpu.migration.allowV3Principal",
        ),
        (r#"mesh.authority.groups = { wheel = 0; };"#, "mesh.authority.groups"),
    ] {
        let error = eval_inline(extra).expect_err("removed selector must be rejected");
        match error {
            NixCfgError::UnknownOption { attr_path: actual, .. } => {
                assert_eq!(actual, attr_path, "{extra}");
            }
            other => panic!("{extra}: expected UnknownOption, got {other:?}"),
        }
    }
}

#[test]
fn canonical_security_fixture_omits_removed_selectors() {
    let fixture = repo_root().join("gates/nixcfg/fixtures/valid-sec-roads-mig.nix");
    for arch in ["x86_64", "aarch64"] {
        let evaluated =
            evaluate_node_config(&StdFsLoader, fixture.to_str().unwrap(), arch).unwrap();
        let json = evaluated.spec.to_canonical_json();
        for removed in ["vaultVersion", "noiseIkV2", "offlineV2", "allowV3Principal"] {
            assert!(!json.contains(removed), "{removed} remained in canonical spec: {json}");
        }
        let emitted = emit_configuration_nix(&evaluated.spec);
        for removed in ["vaultVersion", "noiseIkV2", "offlineV2", "allowV3Principal"] {
            assert!(!emitted.contains(removed), "{removed} emitted: {emitted}");
        }
    }
}

#[test]
fn full_width_principal_uids_round_trip_as_decimal_strings() {
    let fixture = repo_root().join("gates/nixcfg/fixtures/valid-git-toolchain-users.nix");
    for arch in ["x86_64", "aarch64"] {
        let evaluated =
            evaluate_node_config(&StdFsLoader, fixture.to_str().unwrap(), arch).unwrap();
        assert_eq!(
            evaluated.spec.users.principals.get("glenda").unwrap().uid,
            "9007199254740993"
        );
        assert_eq!(
            evaluated.spec.users.principals.get("drawterm").unwrap().uid,
            "18446744073709551615"
        );
        let json = evaluated.spec.to_canonical_json();
        assert!(json.contains(r#""glenda":{"groups":["wheel","compute"],"home":"/usr/glenda","uid":"9007199254740993"}"#));
        assert!(json.contains(r#""drawterm":{"groups":["members"],"home":"/usr/drawterm","uid":"18446744073709551615"}"#));
        let emitted = emit_configuration_nix(&evaluated.spec);
        assert!(emitted.contains(r#"uid = "9007199254740993";"#), "{emitted}");
        assert!(emitted.contains(r#"uid = "18446744073709551615";"#), "{emitted}");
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
fn rexec_is_disabled_by_default_and_does_not_open_17009() {
    let evaluated = eval_inline("").expect("default rexec config");
    let rexec = &evaluated.spec.services.rexec;
    assert!(!rexec.enable);
    assert_eq!(rexec.listen_addr, "tcp!*!17009");
    assert_eq!(rexec.service, "rexec");
    assert_eq!(rexec.dom, None);
    assert_eq!(rexec.user, None);
    assert_eq!(rexec.uid, None);
    assert_eq!(rexec.profile, None);
    assert_eq!(rexec.rpc, None);
    assert_eq!(rexec.publication, None);
    assert_eq!(rexec.receipt, None);
    assert_eq!(rexec.witness, None);
    assert_eq!(rexec.node_digest, None);
    assert_eq!(rexec.epoch_floor, 1);
    let json = evaluated.spec.to_canonical_json();
    assert!(json.contains(
        r#""rexec":{"dom":null,"enable":false,"epochFloor":1,"listenAddr":"tcp!*!17009","nodeDigest":null,"profile":null,"publication":null,"receipt":null,"rpc":null,"service":"rexec","uid":null,"user":null,"witness":null}"#
    ));
    let emitted = emit_configuration_nix(&evaluated.spec);
    assert!(!emitted.contains("rexec = {"), "{emitted}");
    assert!(!emitted.contains("tcp!*!17009"), "{emitted}");
}

#[test]
fn full_rexec_config_emits_canonical_vocabulary_and_round_trips() {
    for arch in ["x86_64", "aarch64"] {
        let evaluated = eval_inline(REXEC_FULL_BLOCK).expect("full rexec config");
        let rexec = &evaluated.spec.services.rexec;
        assert!(rexec.enable);
        assert_eq!(rexec.listen_addr, "tcp!127.0.0.1!17109");
        assert_eq!(rexec.service, "rexec");
        assert_eq!(rexec.dom.as_deref(), Some("acme.r9"));
        assert_eq!(rexec.user.as_deref(), Some("rexecsvc"));
        assert_eq!(rexec.uid.as_deref(), Some("18446744073709551615"));
        assert_eq!(rexec.profile.as_deref(), Some("rexec-prof"));
        assert_eq!(rexec.rpc.as_deref(), Some("/mnt/factotum/rpc"));
        assert_eq!(rexec.publication.as_deref(), Some("/n/dom/acme.r9/publication"));
        assert_eq!(rexec.receipt.as_deref(), Some("/n/dom/acme.r9/publication/current.ack"));
        assert_eq!(
            rexec.witness.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
        assert_eq!(
            rexec.node_digest.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(rexec.epoch_floor, 7);
        assert_eq!(
            rexec.rexexec_args(),
            vec![
                "dom=acme.r9".to_owned(),
                "service=rexec".to_owned(),
                "user=rexecsvc".to_owned(),
                "uid=18446744073709551615".to_owned(),
                "profile=rexec-prof".to_owned(),
                "rpc=/mnt/factotum/rpc".to_owned(),
                "publication=/n/dom/acme.r9/publication".to_owned(),
                "receipt=/n/dom/acme.r9/publication/current.ack".to_owned(),
                "witness=abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
                    .to_owned(),
                "node_digest=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    .to_owned(),
                "epoch_floor=7".to_owned(),
            ]
        );
        assert_eq!(r9_nixcfg::schema::REXEC_SERVICE, "rexec");
        assert_eq!(r9_nixcfg::schema::REXEC_EXECUTABLE, "/bin/rexexec");
        let listen = rexec.listen_command();
        assert_eq!(listen[0], "listen1");
        assert_eq!(listen[1], "-t");
        assert_eq!(listen[2], "tcp!127.0.0.1!17109");
        assert_eq!(listen[3], "/bin/rexexec");
        assert_eq!(&listen[4..], rexec.rexexec_args().as_slice());
        for arg in rexec.rexexec_args() {
            for legacy in [
                "crl=",
                "required_groups=",
                "factotum_rpc=",
                "addr=",
                "node=",
                "key=",
                "mask=",
                "groups=",
                "netdir=",
            ] {
                assert!(!arg.starts_with(legacy), "legacy rexec field in {arg}");
            }
        }

        let json = evaluated.spec.to_canonical_json();
        assert!(json.contains(r#""uid":"18446744073709551615""#));
        assert!(json.contains(r#""epochFloor":7"#));
        assert!(json.contains(r#""service":"rexec""#));
        let emitted = emit_configuration_nix(&evaluated.spec);
        for needle in [
            "rexec = {",
            "listenAddr = \"tcp!127.0.0.1!17109\";",
            "dom = \"acme.r9\";",
            "user = \"rexecsvc\";",
            "uid = \"18446744073709551615\";",
            "profile = \"rexec-prof\";",
            "rpc = \"/mnt/factotum/rpc\";",
            "publication = \"/n/dom/acme.r9/publication\";",
            "receipt = \"/n/dom/acme.r9/publication/current.ack\";",
            "nodeDigest = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\";",
            "epochFloor = 7;",
        ] {
            assert!(emitted.contains(needle), "missing {needle} in emitted config:\n{emitted}");
        }
        for forbidden in [
            "crl =",
            "requiredGroups",
            "factotumRpc",
            "staticKey",
            "anonymous",
            "legacy",
            "!priv",
            "!sign",
            "!psk",
            "password",
            "secret",
        ] {
            assert!(!emitted.contains(forbidden), "forbidden {forbidden} in emitted config");
        }

        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
        loader.insert("/cfg/r9/configuration.nix", &emitted);
        let reparsed = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", arch)
            .expect("emitted rexec config re-evaluates");
        assert_eq!(
            reparsed.spec.to_canonical_json(),
            evaluated.spec.to_canonical_json(),
            "{arch}"
        );
    }
}

#[test]
fn rexec_enable_stages_canonical_packages_and_disabled_does_not() {
    let disabled = eval_inline("").expect("default rexec config");
    assert!(!disabled.spec.services.rexec.enable);
    let disabled_packages = &disabled.spec.environment.system_packages;
    // nettools is already in the base system set; the rexec role must not add
    // cpusrv/factotum (or open 17009) unless enabled.
    assert!(disabled_packages.contains(&"nettools".to_owned()));
    assert!(!disabled_packages.contains(&"cpusrv".to_owned()));
    assert!(!disabled_packages.contains(&"factotum".to_owned()));

    let enabled = eval_inline(REXEC_FULL_BLOCK).expect("enabled rexec config");
    assert!(enabled.spec.services.rexec.enable);
    for name in ["nettools", "cpusrv", "factotum"] {
        assert!(
            enabled.spec.environment.system_packages.contains(&name.to_owned()),
            "enabled rexec must stage {name}"
        );
    }
    let json = enabled.spec.to_canonical_json();
    for name in ["nettools", "cpusrv", "factotum"] {
        assert!(json.contains(&format!(r#""{name}""#)), "canonical JSON missing {name}");
    }
}

#[test]
fn rexec_rejects_legacy_and_unknown_fields() {
    for field in [
        "crl",
        "requiredGroups",
        "factotumRpc",
        "staticKey",
        "staticKeys",
        "key",
        "keys",
        "keyFile",
        "masks",
        "groupMask",
        "groups64",
        "anonymous",
        "legacy",
        "netdir",
        "addr",
        "node",
        "port",
        "secret",
        "privateKey",
        "psk",
        "password",
        "priv",
        "sign",
    ] {
        let extra = format!(r#"services.rexec.{field} = "legacy";"#);
        let error = eval_inline(&extra).expect_err("legacy rexec field must fail");
        match error {
            NixCfgError::UnknownOption { attr_path, .. } => {
                assert_eq!(attr_path, format!("services.rexec.{field}"), "{extra}");
            }
            other => panic!("{extra}: expected UnknownOption, got {other:?}"),
        }
    }
    let error = eval_inline(r#"services.rexec.service = "import";"#)
        .expect_err("only rexec service mode is accepted");
    assert_eq!(error.schema_code(), Some("E_REXEC_CONFIG"), "{error}");
}

#[test]
fn rexec_requires_complete_canonical_configuration_when_enabled() {
    let missing_enable = eval_inline(
        r#"
        services.rexec.enable = true;
        "#,
    )
    .expect_err("incomplete enabled rexec config must fail");
    assert_eq!(missing_enable.schema_code(), Some("E_REXEC_CONFIG"), "{missing_enable}");

    let missing_witness = eval_inline(
        r#"
        services.rexec = {
          enable = true;
          dom = "acme.r9";
          user = "rexecsvc";
          uid = "1000";
          profile = "rexec";
          rpc = "/mnt/factotum/rpc";
          publication = "/n/dom/acme.r9/publication";
          receipt = "/n/dom/acme.r9/publication/current.ack";
          nodeDigest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        };
        "#,
    )
    .expect_err("missing witness must fail");
    assert_eq!(missing_witness.schema_code(), Some("E_REXEC_CONFIG"), "{missing_witness}");
}

fn rexec_block_override(field: &str, value: &str) -> String {
    let fields = [
        ("enable", "false"),
        ("listenAddr", "\"tcp!*!17009\""),
        ("service", "\"rexec\""),
        ("dom", "\"acme.r9\""),
        ("user", "\"rexecsvc\""),
        ("uid", "\"1000\""),
        ("profile", "\"rexec\""),
        ("rpc", "\"/mnt/factotum/rpc\""),
        ("publication", "\"/n/dom/acme.r9/publication\""),
        ("receipt", "\"/n/dom/acme.r9/publication/current.ack\""),
        ("witness", "\"1111111111111111111111111111111111111111111111111111111111111111\""),
        ("nodeDigest", "\"2222222222222222222222222222222222222222222222222222222222222222\""),
        ("epochFloor", "1"),
    ];
    let mut out = String::from("services.rexec = {\n");
    for (key, default) in fields {
        let chosen = if key == field { value } else { default };
        out.push_str(&format!("  {key} = {chosen};\n"));
    }
    out.push_str("};\n");
    out
}

#[test]
fn rexec_checks_sni_ports_accounts_and_field_validation() {
    for (field, value, expected) in [
        ("dom", "\"bad dom\"", "E_REXEC_CONFIG"),
        ("dom", "\"acme..r9\"", "E_REXEC_CONFIG"),
        ("dom", "\"\"", "E_REXEC_CONFIG"),
        ("user", "\"none\"", "E_REXEC_CONFIG"),
        ("user", "\"root\"", "E_REXEC_CONFIG"),
        ("user", "\"1bad\"", "E_REXEC_CONFIG"),
        ("user", "\"bad/user\"", "E_REXEC_CONFIG"),
        ("profile", "\"../bad\"", "E_REXEC_CONFIG"),
        ("profile", "\"has space\"", "E_REXEC_CONFIG"),
        ("listenAddr", "\"17009\"", "E_REXEC_CONFIG"),
        ("listenAddr", "\"tcp!*!0\"", "E_REXEC_CONFIG"),
        ("listenAddr", "\"tcp!*!65536\"", "E_REXEC_CONFIG"),
        ("listenAddr", "\"tcp!*!70000\"", "E_REXEC_CONFIG"),
        ("listenAddr", "\"udp!*!17009\"", "E_REXEC_CONFIG"),
        ("epochFloor", "0", "E_REXEC_CONFIG"),
        ("epochFloor", "65536", "E_REXEC_CONFIG"),
        ("witness", "\"abcdef\"", "E_REXEC_CONFIG"),
        (
            "witness",
            "\"0000000000000000000000000000000000000000000000000000000000000000\"",
            "E_REXEC_CONFIG",
        ),
        (
            "nodeDigest",
            "\"zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\"",
            "E_REXEC_CONFIG",
        ),
        ("rpc", "\"relative/rpc\"", "E_INLINE_SECRET_FORBIDDEN"),
        ("publication", "\"/a/../b\"", "E_INLINE_SECRET_FORBIDDEN"),
        ("receipt", "\"nvram://acme.r9/ack\"", "E_INLINE_SECRET_FORBIDDEN"),
        ("uid", "\"0\"", "E_INVALID_UID"),
        ("uid", "\"01\"", "E_INVALID_UID"),
        ("uid", "\"abc\"", "E_INVALID_UID"),
        ("uid", "\"18446744073709551616\"", "E_INVALID_UID"),
    ] {
        let extra = rexec_block_override(field, value);
        let error = eval_inline(&extra)
            .expect_err(&format!("invalid rexec binding accepted: {field} = {value}"));
        assert_eq!(error.schema_code(), Some(expected), "{field} = {value}: {error}");
    }

    // Numeric uid literal is rejected by type instead of being narrowed to 64 bits.
    let error = eval_inline(&rexec_block_override("uid", "1000"))
        .expect_err("numeric uid must not be accepted");
    assert!(!matches!(error, NixCfgError::SchemaInvariant { .. }), "{error}");

    // Boundary values remain valid.
    let max_epoch = rexec_block_override("epochFloor", "65535");
    let evaluated = eval_inline(&max_epoch).expect("max epochFloor accepted");
    assert_eq!(evaluated.spec.services.rexec.epoch_floor, 65535);
    let valid = eval_inline(REXEC_FULL_BLOCK).expect("valid full rexec config");
    assert_eq!(valid.spec.services.rexec.uid.as_deref(), Some("18446744073709551615"));
    assert!(valid.spec.to_canonical_json().contains(r#""uid":"18446744073709551615""#));
    assert!(emit_configuration_nix(&valid.spec).contains(r#"uid = "18446744073709551615";"#));
}

#[test]
fn principal_uid_and_policy_seq_reject_noncanonical_text() {
    for extra in [
        r#"users.principals.alice = { uid = "0"; };"#,
        r#"users.principals.alice = { uid = "01"; };"#,
        r#"users.principals.alice = { uid = "18446744073709551616"; };"#,
    ] {
        let error = eval_inline(extra).expect_err("invalid uid rejected");
        assert_eq!(error.schema_code(), Some("E_INVALID_UID"), "{extra}: {error}");
    }
    for extra in [
        r#"mesh.rbac.policySeq = "01";"#,
        r#"mesh.rbac.policySeq = "18446744073709551616";"#,
        r#"mesh.rbac.policySeq = 1;"#,
    ] {
        let error = eval_inline(extra).expect_err("invalid policySeq rejected");
        assert_eq!(error.schema_code(), Some("E_RBAC_QUOTA"), "{extra}: {error}");
    }
}
