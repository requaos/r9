use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use inst::wizard::{HardwareInventory, ProbedDisk};
use inst::{InstOptions, build_core, parse_args, run_with};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, SourceTree, TreeEntry, blake3_hash, encode_hex,
    public_key_from_seed,
};

const SEED: [u8; 32] = [0x77u8; 32];

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * 1024 * 1024 * 1024,
            sector_size: 4096,
        }],
        ..HardwareInventory::default()
    }
}

fn scratch(label: &str) -> PathBuf {
    let dir = PathBuf::from(format!("/tmp/r9ff-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stage_local_packages(
    source: &Path,
    core: &inst::wizard::WizardCore,
    arch: PkgArch,
) -> String {
    let closure = core.package_closure();
    let mut entries = Vec::new();
    let mut blobs = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut add = |name: &str, layer: &str| {
        if !seen.insert(name.to_owned()) {
            return;
        }
        let bytes = if layer == "source" {
            SourceTree::new(vec![TreeEntry::file(
                format!("{name}.txt"),
                0o644,
                format!("source-{name}").into_bytes(),
            )])
            .unwrap()
            .encode()
        } else {
            format!("blob-{name}").into_bytes()
        };
        let score = blake3_hash(&bytes);
        let tree_root = if layer == "source" { encode_hex(&score) } else { String::new() };
        let bins = if layer == "source" {
            Vec::new()
        } else {
            vec![format!("/<objtype>/bin/{name}")]
        };
        entries.push(PkgRecord::new(name, "1.0.0", arch, score, layer, bins, tree_root));
        blobs.push((encode_hex(&score), bytes));
    };
    for name in &closure.initrd {
        add(name, "initrd");
    }
    for name in &closure.system {
        add(name, "system");
    }
    for name in &closure.source_trees {
        add(name, "source");
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let index = PkgIndex::new(arch, 1_700_000_000, entries).unwrap().signed(&SEED).unwrap();
    fs::create_dir_all(source.join("pkgs-store")).unwrap();
    fs::write(source.join("pkgs.idx"), index.encode().unwrap()).unwrap();
    for (score, bytes) in blobs {
        fs::write(source.join("pkgs-store").join(score), bytes).unwrap();
    }
    encode_hex(&public_key_from_seed(&SEED))
}

fn capture_script(dir: &Path) -> (PathBuf, PathBuf) {
    let capture = dir.join("argv.txt");
    let script = dir.join("rebuild");
    fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", capture.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, capture)
}

#[test]
fn factory_reset_apply_stages_packages_mesh_and_invokes_factory_reset() {
    let dir = scratch("ok");
    let stage = dir.join("stage");
    let source = dir.join("src");
    let password_file = dir.join("pw");
    fs::write(&password_file, "first-pass\n").unwrap();
    let (script, capture) = capture_script(&dir);
    let options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        root: dir.join("root").to_string_lossy().into_owned(),
        disk_device: Some("/dev/nvme0n1".to_owned()),
        rebuild_bin: script.to_string_lossy().into_owned(),
        factory_reset: true,
        confirm_reset: Some("ERASE".to_owned()),
        password_file: Some(password_file.to_string_lossy().into_owned()),
        package_source_dir: Some(source.to_string_lossy().into_owned()),
        mesh_endpoint: Some("192.0.2.10".to_owned()),
        ..InstOptions::default()
    };
    let core = build_core(&options, inventory()).unwrap();
    let pubkey = stage_local_packages(&source, &core, PkgArch::Amd64);
    let mut options = options;
    options.package_pubkey = Some(pubkey.clone());
    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines.iter().any(|line| line.contains("staged packages")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("staged mesh authority")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("invoking") && line.contains("factory-reset")));

    let argv: Vec<String> =
        fs::read_to_string(&capture).unwrap().lines().map(str::to_owned).collect();
    assert_eq!(argv[0], "factory-reset");
    assert!(argv.contains(&"--stage-dir".to_owned()));
    assert!(argv.contains(&"--config".to_owned()));
    assert!(argv.contains(&"--root".to_owned()));
    assert!(argv.contains(&"--disk".to_owned()));
    assert!(argv.contains(&"/dev/nvme0n1".to_owned()));
    assert!(argv.contains(&"--confirm-reset".to_owned()));
    assert!(!argv.contains(&"--yes".to_owned()));

    assert!(stage.join("pkgs.verified").is_file());
    assert!(stage.join("pkgs.idx").is_file());
    let mesh = stage.join("adm/mesh/glenda.r9");
    let ca_pub = fs::read_to_string(mesh.join("ca.pub")).unwrap();
    let config = fs::read_to_string(stage.join("configuration.nix")).unwrap();
    assert!(config.contains(&format!("rootCaPub = \"{}\"", ca_pub.trim())), "{config}");
    assert!(!config.contains("first-pass"));
    assert!(mesh.join("ca.key").is_file());
    assert!(mesh.join("dom.psk").is_file());
    assert!(stage.join("usr/glenda/lib/mesh.vault").is_file());
    let mode = fs::metadata(mesh.join("ca.key")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn factory_reset_bad_package_signature_never_invokes_destructive_command() {
    let dir = scratch("bad");
    let stage = dir.join("stage");
    let source = dir.join("src");
    let password_file = dir.join("pw");
    fs::write(&password_file, "first-pass\n").unwrap();
    let (script, capture) = capture_script(&dir);
    let options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        root: dir.join("root").to_string_lossy().into_owned(),
        rebuild_bin: script.to_string_lossy().into_owned(),
        factory_reset: true,
        confirm_reset: Some("ERASE".to_owned()),
        password_file: Some(password_file.to_string_lossy().into_owned()),
        package_source_dir: Some(source.to_string_lossy().into_owned()),
        package_pubkey: Some("aa".repeat(32)),
        mesh_endpoint: Some("192.0.2.10".to_owned()),
        ..InstOptions::default()
    };
    let core = build_core(&options, inventory()).unwrap();
    stage_local_packages(&source, &core, PkgArch::Amd64);
    let error = run_with(&options, inventory()).unwrap_err();
    assert!(
        error.contains("signature") || error.contains("public key") || error.contains("package"),
        "{error}"
    );
    assert!(!capture.exists(), "destructive command must not run after staging failure");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn factory_reset_cli_requires_typed_confirmation_and_parses_new_flags() {
    assert!(parse_args(&["--factory-reset".to_owned()]).is_err());
    assert!(parse_args(&["--factory-reset".to_owned(), "--confirm-reset".to_owned()]).is_err());
    let parsed = parse_args(&[
        "--factory-reset".to_owned(),
        "--confirm-reset".to_owned(),
        "ERASE".to_owned(),
        "--package-pubkey".to_owned(),
        "ab".repeat(32),
        "--user".to_owned(),
        "alice".to_owned(),
        "--uid".to_owned(),
        "1001".to_owned(),
    ])
    .unwrap();
    assert!(parsed.factory_reset);
    assert_eq!(parsed.confirm_reset.as_deref(), Some("ERASE"));
    assert_eq!(parsed.user.as_deref(), Some("alice"));
    assert_eq!(parsed.uid.as_deref(), Some("1001"));
    build_core(&parsed, inventory()).unwrap();
}

#[test]
fn inst_factory_stage_is_accepted_and_seeded_by_r9_rebuild_factory_reset() {
    let dir = scratch("e2e");
    let stage = dir.join("stage");
    let source = dir.join("src");
    let target = dir.join("root");
    let nvram = dir.join("nvram");
    fs::write(&nvram, vec![0u8; 4 * 1024 * 1024]).unwrap();
    let password_file = dir.join("pw");
    fs::write(&password_file, "first-pass\n").unwrap();
    let (script, _capture) = capture_script(&dir);
    let mut options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        root: target.to_string_lossy().into_owned(),
        rebuild_bin: script.to_string_lossy().into_owned(),
        factory_reset: true,
        confirm_reset: Some("ERASE".to_owned()),
        password_file: Some(password_file.to_string_lossy().into_owned()),
        package_source_dir: Some(source.to_string_lossy().into_owned()),
        mesh_endpoint: Some("192.0.2.10".to_owned()),
        ..InstOptions::default()
    };
    let core = build_core(&options, inventory()).unwrap();
    let pubkey = stage_local_packages(&source, &core, PkgArch::Amd64);
    options.package_pubkey = Some(pubkey.clone());
    run_with(&options, inventory()).unwrap();

    let verified = r9_rebuild::factory::verify_stage(
        &stage,
        Some(&stage.join("configuration.nix")),
        "x86_64",
        Some(&pubkey),
    )
    .expect("r9-rebuild verifies the staged closure before erasure");
    assert_eq!(verified.spec.sysname, "desk");

    let request = r9_rebuild::factory::FactoryResetRequest {
        stage_dir: stage.clone(),
        config: Some(stage.join("configuration.nix")),
        root: target.clone(),
        disk: None,
        nvram: Some(nvram.to_string_lossy().into_owned()),
        pkg_pubkey: Some(pubkey),
        arch: "x86_64".to_owned(),
        yes: true,
        reboot: false,
    };
    let report = r9_rebuild::factory::run_factory_reset(&request).unwrap();
    assert!(report.seeded);
    assert!(report.nvram_erased);
    assert!(target.join("cfg/r9/configuration.nix").is_file());
    assert!(!target.join("cfg/r9/current").exists());
    assert!(!target.join("cfg/r9/install-complete").exists());
    assert!(target.join("adm/mesh/glenda.r9/ca.key").is_file());
    assert!(target.join("adm/mesh/glenda.r9/dom.psk").is_file());
    assert!(target.join("usr/glenda/lib/mesh.vault").is_file());
    let ca_pub = fs::read_to_string(target.join("adm/mesh/glenda.r9/ca.pub")).unwrap();
    let config = fs::read_to_string(target.join("cfg/r9/configuration.nix")).unwrap();
    assert!(config.contains(&format!("rootCaPub = \"{}\"", ca_pub.trim())), "{config}");
    let mode = fs::metadata(target.join("adm/mesh/glenda.r9/ca.key"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let _ = fs::remove_dir_all(&dir);
}

struct NoClaim;
impl r9_rebuild::bootstrap::EnrollClaim for NoClaim {
    fn claim(&mut self, _endpoint: &str, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
        Err("no claim in host test".to_owned())
    }
}

#[test]
fn staged_mesh_identity_drives_live_genesis_without_different_ca_or_psk() {
    use r9_nixcfg::schema::UnlockPolicy;
    use r9_rebuild::bootstrap::{GenesisInputs, GenesisPaths, PrimarySecret, run_genesis};
    use r9_rebuild::nvram::{DeterministicEntropy, KdfParams};
    let dir = scratch("genesis");
    let stage = dir.join("stage");
    let source = dir.join("src");
    let password_file = dir.join("pw");
    fs::write(&password_file, "first-pass\n").unwrap();
    let nvram = dir.join("nvram");
    fs::write(&nvram, vec![0u8; 4 * 1024 * 1024]).unwrap();
    let (script, _capture) = capture_script(&dir);
    let mut options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        root: dir.join("root").to_string_lossy().into_owned(),
        rebuild_bin: script.to_string_lossy().into_owned(),
        factory_reset: true,
        confirm_reset: Some("ERASE".to_owned()),
        password_file: Some(password_file.to_string_lossy().into_owned()),
        package_source_dir: Some(source.to_string_lossy().into_owned()),
        mesh_endpoint: Some("192.0.2.10".to_owned()),
        ..InstOptions::default()
    };
    let core = build_core(&options, inventory()).unwrap();
    let pubkey = stage_local_packages(&source, &core, PkgArch::Amd64);
    options.package_pubkey = Some(pubkey);
    run_with(&options, inventory()).unwrap();
    let staged_ca = fs::read_to_string(stage.join("adm/mesh/glenda.r9/ca.pub")).unwrap();
    let staged_psk = fs::read_to_string(stage.join("adm/mesh/glenda.r9/dom.psk")).unwrap();
    let config_path = stage.join("configuration.nix");
    let hardware_path = stage.join("hardware.nix");
    let hardware = fs::read_to_string(&hardware_path).unwrap();
    let patched = r9_nixcfg::patch_nix_attr_lossless(
        &hardware,
        &["boot", "nvram", "partition"],
        &r9_nixcfg::NixValue::Str(nvram.to_string_lossy().into_owned()),
    )
    .unwrap();
    fs::write(&hardware_path, patched).unwrap();
    let config = fs::read_to_string(&config_path).unwrap();
    let patched_config = r9_nixcfg::patch_nix_attr_lossless(
        &config,
        &["boot", "nvram", "partition"],
        &r9_nixcfg::NixValue::Str(nvram.to_string_lossy().into_owned()),
    )
    .unwrap();
    fs::write(&config_path, patched_config).unwrap();
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        config_path.to_str().unwrap(),
        "x86_64",
    )
    .unwrap();
    let paths = GenesisPaths::for_root(&stage);
    let mut entropy = DeterministicEntropy::from_label(b"inst-factory-genesis");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let op_params = KdfParams::reduced_for_tests(UnlockPolicy::DualOperator);
    let inputs = GenesisInputs {
        primary: PrimarySecret::Passphrase(b"first-pass".to_vec()),
        operator: None,
        recovery: None,
        node_x25519_seed: None,
        beacon_seed: None,
        sas: None,
    };
    let mut claim = NoClaim;
    let report = run_genesis(
        &evaluated.spec,
        config_path.to_str().unwrap(),
        &paths,
        &inputs,
        &mut entropy,
        &params,
        &op_params,
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.root_ca_pub, staged_ca.trim());
    assert_eq!(report.scenario, "1B");
    let final_config = fs::read_to_string(&config_path).unwrap();
    assert!(final_config.contains(&format!("rootCaPub = \"{}\"", staged_ca.trim())));
    let mut store = r9_rebuild::nvram::FileBlockStore::open(nvram.to_str().unwrap()).unwrap();
    let (_seq, plain) = r9_rebuild::nvram::read_latest_vault_record_with_params(
        &mut store,
        r9_rebuild::nvram::VaultKind::PrimaryNodeKeys,
        b"first-pass",
        &params,
    )
    .unwrap();
    let text = String::from_utf8_lossy(&plain);
    assert!(text.contains(&format!("pub={}", staged_ca.trim())), "{text}");
    assert!(text.contains(&format!("!psk={}", staged_psk.trim())), "{text}");
    assert!(text.contains("proto=mesh_id role=server"), "{text}");
    let _ = fs::remove_dir_all(&dir);
}


#[test]
fn rv2_live_staging_failures_leave_media_unchanged_and_secrets_absent() {
    let dir = scratch("rv2-stage");
    let stage = dir.join("inst-stage");
    let source = dir.join("src");
    let password = "rv2-staging-secret-pass";
    let password_file = dir.join("pw");
    fs::write(&password_file, format!("{password}\n")).unwrap();
    let media = dir.join("sdcard.img");
    let original_media = b"RV2-SACRIFICIAL-SD-CONTENT-MUST-NOT-CHANGE".repeat(64);
    fs::write(&media, &original_media).unwrap();
    let (script, capture) = capture_script(&dir);
    let options = InstOptions {
        stage_dir: stage.to_string_lossy().into_owned(),
        root: dir.join("root").to_string_lossy().into_owned(),
        disk_device: Some(media.to_string_lossy().into_owned()),
        rebuild_bin: script.to_string_lossy().into_owned(),
        factory_reset: true,
        confirm_reset: Some("ERASE".to_owned()),
        password_file: Some(password_file.to_string_lossy().into_owned()),
        package_source_dir: Some(source.to_string_lossy().into_owned()),
        mesh_endpoint: Some("192.0.2.10".to_owned()),
        arch: Some("riscv64".to_owned()),
        ..InstOptions::default()
    };
    let core = build_core(&options, inventory()).unwrap();
    let pubkey = stage_local_packages(&source, &core, PkgArch::Riscv64);
    assert_eq!(pubkey.len(), 64);
    let closure = core.package_closure();
    let remote_closure = inst::remote_pkg::PackageClosure::new(
        PkgArch::Riscv64,
        closure.initrd.clone(),
        closure.system.clone(),
        closure.source_trees.clone(),
    );

    // Dry-run RV2 staging writes both Nix files into the live stage directory
    // and never writes secret material or touches the target media.
    let dry_stage = dir.join("dry-stage");
    let mut dry_options = options.clone();
    dry_options.dry_run = true;
    dry_options.non_interactive = true;
    dry_options.diskless = true;
    dry_options.stage_dir = dry_stage.to_string_lossy().into_owned();
    let lines = run_with(&dry_options, inventory()).unwrap();
    assert!(
        lines.iter().any(|line| line.starts_with("OK sysname=desk arch=riscv64 digest=")),
        "{lines:?}"
    );
    let config = fs::read_to_string(dry_stage.join("configuration.nix")).unwrap();
    let hardware = fs::read_to_string(dry_stage.join("hardware.nix")).unwrap();
    assert!(!config.contains(password) && !hardware.contains(password));
    for marker in ["!priv=", "!psk=", "!password=", "dom.psk", "signpriv=", "wifi_psk"] {
        assert!(!config.contains(marker), "configuration.nix leaked {marker}");
        assert!(!hardware.contains(marker), "hardware.nix leaked {marker}");
    }
    assert!(!dry_stage.join("adm/mesh").exists());
    assert!(!capture.exists(), "dry-run invoked r9-rebuild");
    assert_eq!(fs::read(&media).unwrap(), original_media, "target media changed");

    // Signed package staging succeeds for the riscv64 closure, verifies, and
    // leaves no inline secrets in the staged generation files.
    let report = inst::remote_pkg::stage_packages(
        inst::remote_pkg::PackageSource::local(&source),
        &pubkey,
        &remote_closure,
        &stage,
    )
    .expect("riscv64 package staging succeeds");
    assert_eq!(report.arch, PkgArch::Riscv64);
    assert!(!report.packages.is_empty());
    inst::remote_pkg::verify_staged_packages(&stage, &remote_closure, Some(&pubkey))
        .expect("staged riscv64 closure verifies");
    assert!(!stage.join("adm/mesh").exists());
    assert!(!capture.exists(), "package staging invoked r9-rebuild");
    assert_eq!(fs::read(&media).unwrap(), original_media, "target media changed");

    // Wrong trust key: signature verification fails before the destructive
    // command is spawned and the target media stays byte-identical.
    let bad_stage = dir.join("bad-stage");
    let error = inst::remote_pkg::stage_packages(
        inst::remote_pkg::PackageSource::local(&source),
        &"aa".repeat(32),
        &remote_closure,
        &bad_stage,
    )
    .unwrap_err();
    assert!(
        error.contains("signature") || error.contains("public key") || error.contains("package"),
        "{error}"
    );
    assert!(!bad_stage.join("pkgs.verified").exists());
    assert!(!bad_stage.join("pkgs.idx").exists());
    assert!(!capture.exists(), "bad signature invoked r9-rebuild");
    assert_eq!(fs::read(&media).unwrap(), original_media, "target media changed");

    // Insufficient capacity is refused during preflight, before any blob copy
    // or destructive command; the media stays byte-identical.
    let capacity_stage = dir.join("capacity-stage");
    let error = inst::remote_pkg::stage_packages_with_options(
        inst::remote_pkg::PackageSource::local(&source),
        &pubkey,
        &remote_closure,
        &capacity_stage,
        &inst::remote_pkg::StageOptions::default().with_free_bytes(0),
    )
    .unwrap_err();
    assert!(error.contains("insufficient free space"), "{error}");
    assert!(!capacity_stage.join("pkgs.verified").exists());
    assert!(!capacity_stage.join("pkgs.idx").exists());
    assert!(!capture.exists(), "capacity failure invoked r9-rebuild");
    assert_eq!(fs::read(&media).unwrap(), original_media, "target media changed");

    let _ = fs::remove_dir_all(&dir);
}
