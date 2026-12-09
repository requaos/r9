#![forbid(unsafe_code)]

use r9_nixcfg::{EvaluatedGeneration, MemoryLoader, evaluate_node_config};
use r9_rebuild::generation::{
    GenerationBundle, GenerationError, MAX_SAFE_ARGV_LEN, Manifest, UnitKind, UnitSpec,
    compile_generation, compile_units, parse_manifest, serialize_manifest, validate_unit_ids,
};

const ROOT_CA: &str = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";

fn evaluate(source: &str) -> EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", source);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("evaluate")
}

fn compile(gen_num: u32, source: &str) -> GenerationBundle {
    compile_generation(gen_num, &evaluate(source)).expect("compile")
}

fn ids(bundle: &GenerationBundle) -> Vec<&str> {
    bundle.compiled.units.iter().map(|unit| unit.id.as_str()).collect()
}

fn unit<'a>(bundle: &'a GenerationBundle, id: &str) -> &'a UnitSpec {
    bundle
        .compiled
        .units
        .iter()
        .find(|unit| unit.id == id)
        .unwrap_or_else(|| panic!("missing unit {id}: {:?}", ids(bundle)))
}

fn all_non_dmz() -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "company-seed";
            rootCaPub = "{ROOT_CA}";
          }};
          services = {{
            venti = {{
              enable = true;
              arenas = [ "/dev/nvme0n1/arenas0" ];
              index = [ "/dev/nvme0n1/isect0" ];
            }};
            fossil = {{
              enable = true;
              partition = "/dev/nvme0n1/fossil";
            }};
            cpu.enable = true;
            gpu = {{ enable = true; headless = true; inferDaemon.enable = true; }};
            desktop = {{ enable = true; exportRemoteRio = true; }};
            audio = {{ enable = true; exportSink = true; }};
            r9sl.enable = true;
          }};
          system.autoUpgrade.enable = true;
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

fn dmz_only() -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "enroll01"; domain = "acme.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "subordinate-enroll";
            rootCaPub = "{ROOT_CA}";
            attenuatedGroups = [ "members" ];
          }};
          services.dmz = {{
            web.enable = true;
            enroll.enable = true;
            edge.enable = true;
          }};
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

fn join_with_services(gpu_enabled: bool) -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.join.enable = true;
          services.venti = {{
            enable = true;
            arenas = [ "/dev/nvme0n1/arenas0" ];
            index = [ "/dev/nvme0n1/isect0" ];
          }};
          services.cpu.enable = true;
          services.gpu.enable = {gpu_enabled};
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

#[test]
fn all_non_dmz_roles_compile_expected_units_and_service_files() {
    let bundle = compile(42, &all_non_dmz());
    assert_eq!(bundle.compiled.gen_id, "gen-0042");
    assert_eq!(bundle.compiled.gen_dir, "/cfg/r9/generations/gen-0042");
    assert_eq!(bundle.compiled.blake3_digest.len(), 64);

    let expected = [
        "beacon.audio",
        "beacon.cpu",
        "beacon.dom",
        "beacon.fossil",
        "beacon.gpu",
        "beacon.mig",
        "beacon.rio",
        "beacon.venti",
        "discover",
        "domd",
        "exportfs.dom",
        "fossil",
        "migd",
        "r9-cfg-agent",
        "r9-infer",
        "r9sl",
        "rio",
        "venti",
    ];
    assert_eq!(ids(&bundle), expected);
    assert_eq!(
        bundle.compiled.service_files.keys().cloned().collect::<Vec<_>>(),
        vec!["desktop.cfg", "fossil.cfg", "r9sl.cfg", "venti.cfg"]
    );
    assert_eq!(unit(&bundle, "beacon.venti").kind, UnitKind::Beacon);
    assert_eq!(unit(&bundle, "venti").kind, UnitKind::Daemon);
    assert!(unit(&bundle, "beacon.audio").args.iter().any(|arg| arg == "audio:gpu04"));
    assert!(unit(&bundle, "beacon.gpu").args.iter().any(|arg| arg == "venus,headless"));
    assert!(unit(&bundle, "domd").args.iter().any(|arg| arg == "2"));
    for unit in &bundle.compiled.units {
        assert!(unit.args.iter().all(|arg| arg.len() <= MAX_SAFE_ARGV_LEN));
        assert!(unit.bin.len() <= MAX_SAFE_ARGV_LEN);
        assert_eq!(unit.unit_hash.len(), 32);
    }
}

#[test]
fn dmz_roles_compile_daemon_units_and_configs() {
    let bundle = compile(7, &dmz_only());
    for id in
        ["domd", "exportfs.dom", "beacon.dom", "discover", "dmz-web", "dmz-enroll", "dmz-edge"]
    {
        unit(&bundle, id);
    }
    assert_eq!(
        bundle.compiled.service_files.keys().cloned().collect::<Vec<_>>(),
        vec!["dmz-edge.cfg", "dmz-enroll.cfg", "dmz-web.cfg"]
    );
    assert!(bundle.compiled.service_files["dmz-enroll.cfg"].contains("groups members"));
}

#[test]
fn disabled_roles_produce_only_discover() {
    let source = r#"
        { ... }:
        {
          networking = { sysname = "node"; domain = "acme.r9"; };
          mesh.join.enable = true;
          system.stateVersion = "2026.12";
        }
    "#;
    let bundle = compile(1, source);
    assert_eq!(ids(&bundle), vec!["discover"]);
    assert!(bundle.compiled.service_files.is_empty());
}

#[test]
fn same_config_across_generation_numbers_keeps_unit_hashes() {
    let source = join_with_services(true);
    let first = compile(41, &source);
    let second = compile(42, &source);
    assert_ne!(first.compiled.gen_dir, second.compiled.gen_dir);
    let first_hashes: std::collections::BTreeMap<_, _> =
        first.compiled.units.iter().map(|unit| (unit.id.clone(), unit.unit_hash.clone())).collect();
    let second_hashes: std::collections::BTreeMap<_, _> = second
        .compiled
        .units
        .iter()
        .map(|unit| (unit.id.clone(), unit.unit_hash.clone()))
        .collect();
    assert_eq!(first_hashes, second_hashes);
    assert_eq!(first.compiled.service_files, second.compiled.service_files);
}

#[test]
fn changing_one_role_affects_only_its_related_units() {
    let before = compile(41, &join_with_services(false));
    let after = compile(42, &join_with_services(true));

    for id in
        ["discover", "venti", "beacon.venti", "exportfs.cpu", "beacon.cpu", "migd", "beacon.mig"]
    {
        assert_eq!(unit(&before, id).unit_hash, unit(&after, id).unit_hash, "{id}");
    }
    assert!(!ids(&before).contains(&"beacon.gpu"));
    assert!(ids(&after).contains(&"beacon.gpu"));
}

#[test]
fn argv_length_boundary_is_96_accepted_and_97_rejected() {
    let domain96 = "d".repeat(MAX_SAFE_ARGV_LEN);
    let source = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "node"; domain = "{domain96}"; }};
          mesh.join.enable = true;
          system.stateVersion = "2026.12";
        }}
        "#
    );
    let bundle = compile(1, &source);
    let discover = unit(&bundle, "discover");
    assert_eq!(discover.args[1].len(), MAX_SAFE_ARGV_LEN);

    let domain97 = "d".repeat(MAX_SAFE_ARGV_LEN + 1);
    let source = format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "node"; domain = "{domain97}"; }};
          mesh.join.enable = true;
          system.stateVersion = "2026.12";
        }}
        "#
    );
    let err = compile_generation(1, &evaluate(&source)).unwrap_err();
    match err {
        GenerationError::TooLongArgument { unit, field, length } => {
            assert_eq!(unit, "discover");
            assert_eq!(field, "argument");
            assert_eq!(length, MAX_SAFE_ARGV_LEN + 1);
        }
        other => panic!("expected argument-length error, got {other:?}"),
    }
}

#[test]
fn manifest_round_trips_separators_whitespace_equals_backslashes_and_unicode() {
    let source = r#"
        { ... }:
        {
          networking = { sysname = "node"; domain = "acme r9|x=y\nz é"; };
          mesh.join.enable = true;
          system.stateVersion = "2026.12";
        }
    "#;
    let bundle = compile(9, source);
    assert!(bundle.spec.domain.contains('\n'));
    let parsed = parse_manifest(&bundle.manifest).unwrap();
    assert_eq!(
        parsed,
        Manifest {
            version: 1,
            gen_num: 9,
            sysname: "node".to_owned(),
            domain: "acme r9|x=y\nz é".to_owned(),
            digest: bundle.compiled.blake3_digest.clone(),
            units: bundle.compiled.units.clone(),
        }
    );
    assert!(bundle.manifest.contains("\\s"));
    assert!(bundle.manifest.contains("\\p"));
    assert!(bundle.manifest.contains("\\e"));
    assert!(bundle.manifest.contains("\\n"));
}

#[test]
fn repeated_compilation_is_byte_identical() {
    let source = all_non_dmz();
    let first = compile(42, &source);
    let second = compile(42, &source);
    assert_eq!(first, second);
    assert_eq!(first.manifest, second.manifest);
    assert_eq!(
        serialize_manifest(&first.compiled, &first.spec),
        serialize_manifest(&second.compiled, &second.spec)
    );
}

#[test]
fn manifest_parser_rejects_malformed_records() {
    let header =
        format!("# version=1 gen=7 sysname=node domain=acme.r9 digest={}\n", "a".repeat(64));
    let unit = format!(
        "UNIT id=discover kind=daemon hash={} bin=/bin/discover args=-d|acme.r9\n",
        "b".repeat(32)
    );

    assert!(matches!(parse_manifest(&unit), Err(GenerationError::MissingManifestHeader)));
    assert!(matches!(
        parse_manifest(&format!(
            "# version=2 gen=7 sysname=node domain=acme.r9 digest={}\n",
            "a".repeat(64)
        )),
        Err(GenerationError::InvalidManifestVersion(2))
    ));
    assert!(matches!(
        parse_manifest(&format!(
            "{header}UNIT id=a kind=daemon hash={} bin=/bin/a\n",
            "b".repeat(32)
        )),
        Err(GenerationError::InvalidManifestField { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!("{header}{} extra=x\n", unit.trim_end())),
        Err(GenerationError::UnknownManifestField { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!(
            "{header}UNIT id=a id=b kind=daemon hash={} bin=/bin/a args=\n",
            "b".repeat(32)
        )),
        Err(GenerationError::Manifest { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!("{header}{unit}{unit}")),
        Err(GenerationError::Manifest { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!(
            "{header}UNIT id=a kind=service hash={} bin=/bin/a args=\n",
            "b".repeat(32)
        )),
        Err(GenerationError::Manifest { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!("{header}UNIT id=a kind=daemon hash=abc bin=/bin/a args=\n")),
        Err(GenerationError::InvalidHash { .. })
    ));
    assert!(matches!(
        parse_manifest("# version=1 gen=7 sysname=node domain=acme\\\n"),
        Err(GenerationError::Manifest { .. })
    ));
    assert!(matches!(
        parse_manifest("# version=1 gen=7 sysname=node domain=acme\\q digest=abc\n"),
        Err(GenerationError::Manifest { .. })
    ));
    assert!(matches!(
        parse_manifest(&format!("{header}{header}")),
        Err(GenerationError::DuplicateManifestHeader)
    ));
    assert!(matches!(
        parse_manifest(&format!("{unit}{header}")),
        Err(GenerationError::MissingManifestHeader)
    ));
    assert!(matches!(
        parse_manifest(&format!("{header}BOGUS\n")),
        Err(GenerationError::Manifest { .. })
    ));
}

#[test]
fn empty_args_and_special_unit_fields_round_trip() {
    let header =
        format!("# version=1 gen=1 sysname=node domain=acme.r9 digest={}\n", "a".repeat(64));
    let unit = format!(
        "UNIT id=weird\\sunit kind=beacon hash={} bin=/bin/a\\eb args=\\0|x\\py|z\\nq\n",
        "b".repeat(32)
    );
    let parsed = parse_manifest(&format!("{header}{unit}")).unwrap();
    assert_eq!(parsed.units.len(), 1);
    assert_eq!(parsed.units[0].id, "weird unit");
    assert_eq!(parsed.units[0].bin, "/bin/a=b");
    assert_eq!(parsed.units[0].args, vec!["".to_owned(), "x|y".to_owned(), "z\nq".to_owned()]);
}

#[test]
fn duplicate_and_empty_unit_ids_are_rejected() {
    let unit = UnitSpec {
        id: "dup".to_owned(),
        kind: UnitKind::Daemon,
        unit_hash: "a".repeat(32),
        bin: "/bin/a".to_owned(),
        args: Vec::new(),
    };
    assert!(matches!(
        validate_unit_ids(&[unit.clone(), unit]),
        Err(GenerationError::DuplicateUnitId(_))
    ));
    let empty = UnitSpec {
        id: String::new(),
        kind: UnitKind::Daemon,
        unit_hash: "a".repeat(32),
        bin: "/bin/a".to_owned(),
        args: Vec::new(),
    };
    assert!(matches!(validate_unit_ids(&[empty]), Err(GenerationError::EmptyUnitId)));
}

#[test]
fn compile_units_is_deterministic_and_sorted() {
    let evaluated = evaluate(&all_non_dmz());
    let first = compile_units(42, &evaluated).unwrap();
    let second = compile_units(42, &evaluated).unwrap();
    assert_eq!(first, second);
    let mut sorted = first.units.clone();
    sorted.sort_by(|left, right| left.id.cmp(&right.id));
    assert_eq!(first.units, sorted);
    assert_eq!(first.units.len(), 18);
}

#[test]
fn manifest_header_can_precede_comments_and_units() {
    let bundle = compile(3, &join_with_services(false));
    let with_comment = format!("# operator note\n{}", bundle.manifest);
    let parsed = parse_manifest(&with_comment).unwrap();
    assert_eq!(parsed.gen_num, 3);
    assert_eq!(parsed.units, bundle.compiled.units);
}

#[test]
fn generation_metadata_is_independent_of_manifest_escape() {
    let bundle = compile(11, &join_with_services(false));
    let parsed = parse_manifest(&bundle.manifest).unwrap();
    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.gen_num, 11);
    assert_eq!(parsed.sysname, "gpu04");
    assert_eq!(parsed.domain, "acme.r9");
    assert_eq!(parsed.digest, bundle.compiled.blake3_digest);
    assert_eq!(parsed.units, bundle.compiled.units);
}

#[test]
fn manifest_serialization_is_stable_across_repeated_calls() {
    let bundle = compile(12, &all_non_dmz());
    let first = serialize_manifest(&bundle.compiled, &bundle.spec);
    let second = serialize_manifest(&bundle.compiled, &bundle.spec);
    assert_eq!(first, second);
    assert_eq!(first, bundle.manifest);
}

use r9_rebuild::generation::{
    GenerationStore, MemoryGenerationStore, commit_generation, resolve_rollback_target,
    synthesize_plan9_ini,
};

fn store_with_generations(count: u32) -> MemoryGenerationStore {
    let mut store = MemoryGenerationStore::new();
    for gen_num in 1..=count {
        let bundle = compile(gen_num, &join_with_services(false));
        commit_generation(&mut store, bundle, 10).unwrap();
    }
    store
}

fn boot_projection_config() -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "node"; domain = "acme.r9"; }};
          mesh.join.enable = true;
          boot.kernelParams = [ "console=0" "baud=115200" ];
          system.rootfsScore = "{ROOT_CA}";
          system.stateVersion = "2026.12";
        }}
        "#
    )
}

#[test]
fn commit_promotes_current_and_tracks_previous() {
    let store = store_with_generations(3);
    assert_eq!(store.current_generation(), Some("gen-0003"));
    assert_eq!(store.previous_generation(), Some("gen-0002"));
    assert_eq!(
        store.generation_ids(),
        vec!["gen-0001".to_owned(), "gen-0002".to_owned(), "gen-0003".to_owned()]
    );
}

#[test]
fn failed_promotion_leaves_the_previous_generation_active() {
    let mut store = store_with_generations(1);
    assert_eq!(store.current_generation(), Some("gen-0001"));
    store.inject_promotion_failure();
    let bundle = compile(2, &join_with_services(false));
    let err = commit_generation(&mut store, bundle, 10).unwrap_err();
    assert!(matches!(err, GenerationError::PromotionFailed(_)));
    assert_eq!(store.current_generation(), Some("gen-0001"));
    assert_eq!(store.previous_generation(), None);
    assert!(store.get("gen-0002").is_some());
}

#[test]
fn failed_insertion_does_not_promote() {
    let mut store = store_with_generations(1);
    store.inject_insert_failure();
    let bundle = compile(2, &join_with_services(false));
    let err = commit_generation(&mut store, bundle, 10).unwrap_err();
    assert!(matches!(err, GenerationError::InsertFailed(_)));
    assert_eq!(store.current_generation(), Some("gen-0001"));
    assert!(store.get("gen-0002").is_none());
}

#[test]
fn named_and_previous_rollback_targets_validate() {
    let store = store_with_generations(3);
    assert_eq!(resolve_rollback_target(&store, None).unwrap(), "gen-0002");
    assert_eq!(resolve_rollback_target(&store, Some("gen-0001")).unwrap(), "gen-0001");
    assert!(matches!(
        resolve_rollback_target(&store, Some("gen-0003")),
        Err(GenerationError::AlreadyCurrent(_))
    ));
    assert!(matches!(
        resolve_rollback_target(&store, Some("gen-9999")),
        Err(GenerationError::UnknownGeneration(_))
    ));
}

#[test]
fn no_previous_generation_is_an_error() {
    let store = store_with_generations(1);
    assert!(matches!(
        resolve_rollback_target(&store, None),
        Err(GenerationError::NoPreviousGeneration)
    ));
}

#[test]
fn retention_protects_current_and_previous_generations() {
    let mut store = MemoryGenerationStore::new();
    for gen_num in 1..=5 {
        let bundle = compile(gen_num, &join_with_services(false));
        commit_generation(&mut store, bundle, 2).unwrap();
    }
    assert_eq!(store.current_generation(), Some("gen-0005"));
    assert_eq!(store.previous_generation(), Some("gen-0004"));
    assert_eq!(store.generation_ids(), vec!["gen-0004".to_owned(), "gen-0005".to_owned()]);
    store.prune(1).unwrap();
    assert_eq!(store.generation_ids(), vec!["gen-0004".to_owned(), "gen-0005".to_owned()]);
    assert!(matches!(
        resolve_rollback_target(&store, Some("gen-0001")),
        Err(GenerationError::UnknownGeneration(_))
    ));
}

#[test]
fn duplicate_generation_insertion_is_rejected() {
    let mut store = MemoryGenerationStore::new();
    let bundle = compile(1, &join_with_services(false));
    store.insert_bundle(bundle.clone()).unwrap();
    let err = store.insert_bundle(bundle).unwrap_err();
    assert!(matches!(err, GenerationError::DuplicateGeneration(_)));
}

#[test]
fn unknown_promotion_is_rejected() {
    let mut store = MemoryGenerationStore::new();
    let err = store.promote("gen-9999").unwrap_err();
    assert!(matches!(err, GenerationError::UnknownGeneration(_)));
}

#[test]
fn plan9_ini_projection_orders_generations_and_includes_kernel_parameters() {
    let mut store = MemoryGenerationStore::new();
    let source = boot_projection_config();
    for gen_num in 1..=4 {
        commit_generation(&mut store, compile(gen_num, &source), 10).unwrap();
    }
    let first = synthesize_plan9_ini(&store, "gen-0003", 2).unwrap();
    let second = synthesize_plan9_ini(&store, "gen-0003", 2).unwrap();
    assert_eq!(first, second);
    assert!(first.starts_with("# r9-rebuild plan9.ini projection"));
    let menu_4 = first.find("menuitem=gen0004").unwrap();
    let menu_3 = first.find("menuitem=gen0003").unwrap();
    assert!(menu_4 < menu_3);
    assert!(first.contains("menudefault=gen0003,3"));
    let stanza_4 = first.find("[gen0004]").unwrap();
    let stanza_3 = first.find("[gen0003]").unwrap();
    assert!(stanza_4 < stanza_3);
    assert!(first.contains("bootfile=9pc64"));
    assert!(first.contains(&format!("r9.rootfs={ROOT_CA}")));
    assert!(first.contains("console=0"));
    assert!(first.contains("baud=115200"));
}

#[test]
fn plan9_ini_includes_the_default_even_when_retention_is_small() {
    let mut store = MemoryGenerationStore::new();
    for gen_num in 1..=4 {
        commit_generation(&mut store, compile(gen_num, &join_with_services(false)), 10).unwrap();
    }
    let ini = synthesize_plan9_ini(&store, "gen-0001", 2).unwrap();
    assert!(ini.contains("menuitem=gen0004"));
    assert!(ini.contains("menuitem=gen0003"));
    assert!(ini.contains("menuitem=gen0001"));
    assert!(ini.contains("menudefault=gen0001,3"));
    let menu_4 = ini.find("menuitem=gen0004").unwrap();
    let menu_3 = ini.find("menuitem=gen0003").unwrap();
    let menu_1 = ini.find("menuitem=gen0001").unwrap();
    assert!(menu_4 < menu_3 && menu_3 < menu_1);
}

#[test]
fn plan9_ini_rejects_unknown_default_generation() {
    let store = MemoryGenerationStore::new();
    let err = synthesize_plan9_ini(&store, "gen-0001", 2).unwrap_err();
    assert!(matches!(err, GenerationError::UnknownGeneration(_)));
}
