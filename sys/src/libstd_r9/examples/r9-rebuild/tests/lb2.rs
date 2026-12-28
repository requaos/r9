//! LB-2 pins: boot unsealing, key genesis, fleet agent and the CLI remainder.

use std::fs;
use std::path::{Path, PathBuf};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;
use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_nixcfg::schema::UnlockPolicy;
use r9_rebuild::bootstrap::{
    EnrollClaim, GenesisInputs, GenesisPaths, PrimarySecret, install_genesis_requested,
    interactive_sas, run_genesis, unseal_recovery_bundle,
};
use r9_rebuild::nvram::{
    DeterministicEntropy, KdfParams, VaultKind, commit_vault_record, harden_process_memory_at,
    inject_into_factotum, platform_seed_candidates, prompt_console_passphrase_io,
    read_boot_unlock_secret_from, read_latest_vault_record_with_params,
    read_platform_seed_for_root, read_platform_seed_from_candidates,
    unlock_nvram_into_factotum_at,
};
use r9_rebuild::supervisor::{SupervisorLink, send_term_note};
use r9_rebuild::{CliCommand, DEFAULT_CONFIG, arch_from_cputype, parse_cli, probe_local_arch};

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-lb2-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn nvram_file(path: &Path) {
    fs::write(path, []).unwrap();
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_len(4 * 1024 * 1024).unwrap();
}

fn evaluate(source: &str) -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", source);
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config")
}

#[test]
fn cli_defaults_config_for_all_five_config_commands_and_parses_new_commands() {
    for command in ["check", "build", "switch", "install", "test"] {
        let mut argv = vec![command.to_owned()];
        if command == "install" {
            argv.push("--yes".to_owned());
        }
        let parsed = parse_cli(&argv).unwrap();
        let config = match parsed {
            CliCommand::Check { config, .. }
            | CliCommand::Build { config, .. }
            | CliCommand::Switch { config, .. }
            | CliCommand::Install { config, .. }
            | CliCommand::Test { config, .. } => config,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(config, DEFAULT_CONFIG, "{command} defaults --config");
    }
    let agent = parse_cli(&args(&["agent", "--watch", "/n/dom/acme.r9/nodes/gpu04.nix"])).unwrap();
    match agent {
        CliCommand::Agent { watch, .. } => {
            assert_eq!(watch, "/n/dom/acme.r9/nodes/gpu04.nix")
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(parse_cli(&args(&["agent"])).is_err());
    let unlock = parse_cli(&args(&["unlock-ca", "--nvram", "/dev/sdC0/r9nvram"])).unwrap();
    assert_eq!(unlock, CliCommand::UnlockCa { nvram: Some("/dev/sdC0/r9nvram".to_owned()) });
    assert_eq!(parse_cli(&args(&["unlock-ca"])).unwrap(), CliCommand::UnlockCa { nvram: None });
    let boot =
        parse_cli(&args(&["boot-activate", "--nvram", "/dev/sdC0/r9nvram"])).unwrap();
    assert_eq!(
        boot,
        CliCommand::BootActivate {
            generation: None,
            root: "/".to_owned(),
            nvram: Some("/dev/sdC0/r9nvram".to_owned()),
        }
    );
}

#[test]
fn probe_arch_reads_cputype_and_falls_back_to_the_target() {
    assert_eq!(arch_from_cputype("arm64\n"), Some("aarch64"));
    assert_eq!(arch_from_cputype("aarch64"), Some("aarch64"));
    assert_eq!(arch_from_cputype("amd64\n"), Some("x86_64"));
    assert_eq!(arch_from_cputype("x86_64"), Some("x86_64"));
    assert_eq!(arch_from_cputype("riscv64"), Some("riscv64"));
    let probed = probe_local_arch();
    assert!(probed == "aarch64" || probed == "x86_64" || probed == "riscv64");
}

#[test]
fn harden_memory_writes_noswap_and_private_on_separate_lines() {
    let dir = temp_dir("harden");
    let ctl = dir.join("ctl");
    fs::write(&ctl, "").unwrap();
    harden_process_memory_at(ctl.to_str().unwrap()).unwrap();
    assert_eq!(fs::read_to_string(&ctl).unwrap(), "noswap\nprivate\n");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn console_passphrase_reads_raw_without_echo_and_restores_cooked() {
    let dir = temp_dir("passphrase");
    let consctl = dir.join("consctl");
    fs::write(&consctl, b"").unwrap();
    let mut input: &[u8] = b"secret\n";
    let mut output = Vec::new();
    let mut ctl = fs::OpenOptions::new().write(true).open(&consctl).unwrap();
    let secret = prompt_console_passphrase_io(
        "Pass: ",
        &mut input,
        &mut output,
        Some(&mut ctl),
    )
    .unwrap();
    assert_eq!(&secret[..], b"secret");
    assert_eq!(output, b"Pass: \n");
    assert_eq!(fs::read(&consctl).unwrap(), b"rawonrawoff");

    // Closing the ctl restores cooked mode; a second run appends rawoff.
    fs::write(&consctl, b"").unwrap();
    let mut ctl2 = fs::OpenOptions::new().write(true).open(&consctl).unwrap();
    let mut input: &[u8] = b"abx\x7fc\n";
    let mut output = Vec::new();
    let edited = prompt_console_passphrase_io("", &mut input, &mut output, Some(&mut ctl2)).unwrap();
    assert_eq!(&edited[..], b"abc");
    assert_eq!(output, b"\n");
    assert_eq!(fs::read(&consctl).unwrap(), b"rawonrawoff");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn platform_seed_candidates_resolve_host_root_and_live_devcons_fallback() {
    let dir = temp_dir("seedcandidates");
    assert_eq!(
        platform_seed_candidates(&dir),
        vec![format!("{}/dev/platformseed", dir.display())]
    );
    assert_eq!(
        platform_seed_candidates(Path::new("/")),
        vec![
            "/root/dev/platformseed".to_owned(),
            "/dev/platformseed".to_owned(),
            "#c/platformseed".to_owned()
        ]
    );

    let short = dir.join("short");
    fs::write(&short, [0x11u8; 16]).unwrap();
    let valid = dir.join("platformseed");
    fs::write(&valid, [0x5au8; 32]).unwrap();
    let candidates = vec![short.to_string_lossy().into_owned(), valid.to_string_lossy().into_owned()];
    assert_eq!(read_platform_seed_from_candidates(&candidates), Some([0x5au8; 32]));
    assert_eq!(read_platform_seed_from_candidates(&[short.to_string_lossy().into_owned()]), None);
    assert_eq!(read_platform_seed_from_candidates(&[]), None);

    fs::create_dir_all(dir.join("dev")).unwrap();
    fs::write(dir.join("dev/platformseed"), [0x33u8; 32]).unwrap();
    assert_eq!(read_platform_seed_for_root(&dir), Some([0x33u8; 32]));

    let empty = temp_dir("seedempty");
    assert_eq!(read_platform_seed_for_root(&empty), None);
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&empty).unwrap();
}

const JOIN_ROOT_CA: &str = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";

fn join_config(join_attrs: &str) -> String {
    format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "desktop"; domain = "glenda.r9"; }};
          mesh.join = {{
            enable = true;
            {join_attrs}
          }};
          system.stateVersion = "2026.12";
        }}"#
    )
}

#[test]
fn install_genesis_runs_for_authority_and_only_configured_joins_on_live_root() {
    let desktop_like = evaluate(&join_config(&format!(r#"rootCaPub = "{JOIN_ROOT_CA}";"#)));
    assert!(!install_genesis_requested(&desktop_like.spec, Path::new("/"), None));
    assert!(!install_genesis_requested(&desktop_like.spec, Path::new("/"), Some("")));
    assert!(install_genesis_requested(&desktop_like.spec, Path::new("/"), Some("deadbeef")));
    assert!(!install_genesis_requested(
        &desktop_like.spec,
        Path::new("/tmp/r9-rebuild-desktop-root"),
        Some("deadbeef")
    ));

    let token = evaluate(&join_config(&format!(
        r#"rootCaPub = "{JOIN_ROOT_CA}";
            enrollmentMethod = "token-file";
            tokenFile = "/cfg/r9/enroll.r9tok";"#
    )));
    assert!(install_genesis_requested(&token.spec, Path::new("/"), None));
    let mut missing_token = token.spec.clone();
    missing_token.join.token_file = None;
    assert!(!install_genesis_requested(&missing_token, Path::new("/"), None));

    let bundle = evaluate(&join_config(&format!(
        r#"rootCaPub = "{JOIN_ROOT_CA}";
            enrollmentMethod = "offline-bundle";
            bundleFile = "/cfg/r9/approved.r9join";"#
    )));
    assert!(install_genesis_requested(&bundle.spec, Path::new("/"), None));
    let no_bundle = evaluate(&join_config(&format!(
        r#"rootCaPub = "{JOIN_ROOT_CA}";
            enrollmentMethod = "offline-bundle";"#
    )));
    assert!(!install_genesis_requested(&no_bundle.spec, Path::new("/"), None));

    let authority = evaluate(&config_1b("/dev/sdC0/r9nvram"));
    assert!(install_genesis_requested(&authority.spec, Path::new("/"), None));
    assert!(!install_genesis_requested(
        &authority.spec,
        Path::new("/tmp/r9-rebuild-authority-root"),
        None
    ));
    // A ram-ephemeral node has no vault to seal into; its staged mesh
    // identity is projected by meshsetup-activate instead.
    let ephemeral = evaluate(&config_1b("ram-ephemeral"));
    assert!(!install_genesis_requested(&ephemeral.spec, Path::new("/"), None));
}

#[test]
fn boot_secret_uses_platformseed_only_under_platform_seed_policy() {
    let dir = temp_dir("platformseed");
    let seed_path = dir.join("platformseed");
    fs::write(&seed_path, [0x5au8; 32]).unwrap();
    let seed = read_boot_unlock_secret_from(
        UnlockPolicy::PlatformSeed,
        seed_path.to_str().unwrap(),
        || Err("console must not be prompted".to_owned()),
    )
    .unwrap();
    assert_eq!(&seed[..], &[0x5au8; 32]);
    let pass = read_boot_unlock_secret_from(
        UnlockPolicy::Passphrase,
        seed_path.to_str().unwrap(),
        || Ok(b"typed".to_vec()),
    )
    .unwrap();
    assert_eq!(&pass[..], b"typed");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn vault_unseals_into_factotum_ctl_one_line_per_write() {
    let dir = temp_dir("unlock");
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ctl = dir.join("factotum.ctl");
    fs::write(&ctl, "").unwrap();
    let params = KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed);
    let secret = [0x77u8; 32];
    let lines = b"key proto=mesh_ca dom=acme.r9 kid=1 epoch=1 pub=aa\n\
                  key proto=mesh_peer dom=acme.r9 !psk=bb\n";
    {
        use r9_rebuild::nvram::{BlockStore, FileBlockStore};
        let mut store = FileBlockStore::open(device.to_str().unwrap()).unwrap();
        let mut entropy = DeterministicEntropy::from_label(b"unlock");
        store.read_at(0, &mut [0u8; 1]).unwrap();
        commit_vault_record(
            &mut store,
            VaultKind::PrimaryNodeKeys,
            UnlockPolicy::PlatformSeed,
            &secret,
            lines,
            &mut entropy,
            &params,
        )
        .unwrap();
    }
    let seq = unlock_nvram_into_factotum_at(
        device.to_str().unwrap(),
        VaultKind::PrimaryNodeKeys,
        &secret,
        ctl.to_str().unwrap(),
        &params,
    )
    .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(fs::read(&ctl).unwrap(), lines);
    // Comments and empty lines are skipped; one line per write.
    fs::write(&ctl, "").unwrap();
    inject_into_factotum(ctl.to_str().unwrap(), b"# c\n\nkey x=1\n").unwrap();
    assert_eq!(fs::read_to_string(&ctl).unwrap(), "key x=1\n");
    fs::remove_dir_all(&dir).unwrap();
}

fn config_1a(device: &str) -> String {
    format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "da01"; domain = "acme.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "company-seed";
            activeSigningKid = 2;
          }};
          boot.nvram.partition = "{device}";
          services.venti = {{
            enable = true;
            arenas = [ "/dev/nvme0n1/arenas0" ];
            index = [ "/dev/nvme0n1/isect0" ];
          }};
          system.stateVersion = "2026.12";
        }}"#
    )
}

fn config_1b(device: &str) -> String {
    format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "solo01"; domain = "solo.r9"; }};
          mesh.authority = {{
            enable = true;
            mode = "standalone";
          }};
          boot.nvram.partition = "{device}";
          boot.nvram.unlockPolicy = "passphrase";
          system.stateVersion = "2026.12";
        }}"#
    )
}

#[test]
fn genesis_1a_seals_canonical_staged_authority_and_records_recovery() {
    let dir = temp_dir("gen1a");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ca_seed = [0x66u8; 32];
    let issuer_id = [0x44u8; 16];
    let server_seed = [0x77u8; 32];
    let beacon_seed = [0x88u8; 32];
    let psk = [0xaau8; 32];
    let (ca_pub, server_pub, server_node, cred_hex) = write_canonical_staged_state(
        &root,
        "acme.r9",
        "authority",
        &ca_seed,
        issuer_id,
        1,
        1,
        &psk,
        &server_seed,
        &beacon_seed,
        7,
    );
    let config = dir.join("configuration.nix");
    fs::write(&config, config_1a(device.to_str().unwrap())).unwrap();
    let evaluated = evaluate(&config_1a(device.to_str().unwrap()));
    let paths = GenesisPaths::for_root(&root);
    let inputs = GenesisInputs {
        primary: PrimarySecret::PlatformSeed([0x11; 32]),
        operator: Some(b"operator-pass".to_vec()),
        recovery: Some(b"recovery-pass".to_vec()),
        node_x25519_seed: Some([0x22; 32]),
        beacon_seed: Some([0x33; 32]),
        sas: None,
    };
    let mut entropy = DeterministicEntropy::from_label(b"gen1a");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed);
    let op_params = KdfParams::reduced_for_tests(UnlockPolicy::DualOperator);
    let mut claim = NoClaim;
    let report = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &paths,
        &inputs,
        &mut entropy,
        &params,
        &op_params,
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.scenario, "1A");
    assert_eq!(report.primary_seq, 1);
    assert_eq!(report.operator_seq, None);
    assert_eq!(report.cert_serial, Some(7));
    assert_eq!(report.root_ca_pub, hex(&ca_pub));

    let patched = fs::read_to_string(&config).unwrap();
    assert!(patched.contains(&format!("rootCaPub = \"{}\"", report.root_ca_pub)), "{patched}");
    assert!(patched.contains("mode = \"company-seed\""));

    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (seq, plain) =
        read_latest_vault_record_with_params(&mut store, VaultKind::PrimaryNodeKeys, &[0x11; 32], &params)
            .unwrap();
    assert_eq!(seq, 1);
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!(
        "key proto=mesh_ca dom=acme.r9 kid=1 epoch=1 pub={} issuer={}",
        hex(&ca_pub),
        hex(&issuer_id)
    )), "{text}");
    assert!(text.contains(&format!("!psk={}", hex(&psk))), "{text}");
    assert!(text.contains(&format!(
        "key proto=mesh_id role=server dom=acme.r9 issuer={} kid=1 serial=7 cred={cred_hex} !priv={} !sign={}",
        hex(&issuer_id),
        hex(&server_seed),
        hex(&beacon_seed)
    )), "{text}");
    assert!(text.contains(&format!("node={}", hex(&server_node))), "{text}");
    assert!(text.contains(&format!("rs={}", hex(&server_pub))), "{text}");
    assert!(!text.contains(" cert="), "legacy certificate ctl line rejected");

    let recovery = fs::read(paths.resolve("/cfg/r9/root-kid1.recovery")).unwrap();
    assert!(!String::from_utf8_lossy(&recovery).contains(&hex(&ca_seed)));
    let plain_recovery = unseal_recovery_bundle(b"recovery-pass", &recovery, &op_params).unwrap();
    let rtext = String::from_utf8(plain_recovery.to_vec()).unwrap();
    assert!(rtext.contains(&format!("seed={}", hex(&ca_seed))), "{rtext}");
    assert!(rtext.contains(&format!("issuer={}", hex(&issuer_id))), "{rtext}");
    assert!(!paths.resolve("/n/dom/acme.r9/revoked.roar").exists());
    fs::remove_dir_all(&dir).unwrap();
}

struct NoClaim;
impl EnrollClaim for NoClaim {
    fn claim(&mut self, _endpoint: &str, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
        Err("no claim expected".to_owned())
    }
}

#[test]
fn genesis_1b_seals_canonical_staged_authority_under_passphrase() {
    let dir = temp_dir("gen1b");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ca_seed = [0x66u8; 32];
    let issuer_id = [0x44u8; 16];
    let server_seed = [0x77u8; 32];
    let beacon_seed = [0x88u8; 32];
    let psk = [0xaau8; 32];
    let (ca_pub, server_pub, server_node, cred_hex) = write_canonical_staged_state(
        &root,
        "solo.r9",
        "authority",
        &ca_seed,
        issuer_id,
        1,
        1,
        &psk,
        &server_seed,
        &beacon_seed,
        1,
    );
    let config = dir.join("configuration.nix");
    fs::write(&config, config_1b(device.to_str().unwrap())).unwrap();
    let evaluated = evaluate(&config_1b(device.to_str().unwrap()));
    let paths = GenesisPaths::for_root(&root);
    let inputs = GenesisInputs {
        primary: PrimarySecret::Passphrase(b"boot-pass".to_vec()),
        operator: None,
        recovery: None,
        node_x25519_seed: Some([0x44; 32]),
        beacon_seed: Some([0x55; 32]),
        sas: None,
    };
    let mut entropy = DeterministicEntropy::from_label(b"gen1b");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let mut claim = NoClaim;
    let report = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &paths,
        &inputs,
        &mut entropy,
        &params,
        &params,
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.scenario, "1B");
    assert_eq!(report.cert_serial, Some(1));
    assert_eq!(report.root_ca_pub, hex(&ca_pub));
    let patched = fs::read_to_string(&config).unwrap();
    assert!(patched.contains(&format!("rootCaPub = \"{}\"", report.root_ca_pub)));

    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (_seq, plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        b"boot-pass",
        &params,
    )
    .unwrap();
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!(
        "key proto=mesh_ca dom=solo.r9 kid=1 epoch=1 pub={} issuer={}",
        hex(&ca_pub),
        hex(&issuer_id)
    )), "{text}");
    assert!(text.contains(&format!(
        "key proto=mesh_id role=server dom=solo.r9 issuer={} kid=1 serial=1 cred={cred_hex} !priv={} !sign={}",
        hex(&issuer_id),
        hex(&server_seed),
        hex(&beacon_seed)
    )), "{text}");
    assert!(text.contains(&format!("node={}", hex(&server_node))), "{text}");
    assert!(text.contains(&format!("rs={}", hex(&server_pub))), "{text}");
    assert!(!text.contains(" cert="), "legacy certificate ctl line rejected");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unstaged_authority_genesis_is_rejected_without_fallback() {
    let dir = temp_dir("gen-authority-unstaged");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let config = dir.join("configuration.nix");
    fs::write(&config, config_1b(device.to_str().unwrap())).unwrap();
    let evaluated = evaluate(&config_1b(device.to_str().unwrap()));
    let mut entropy = DeterministicEntropy::from_label(b"gen-unstaged");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let err = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &GenesisPaths::for_root(&root),
        &GenesisInputs {
            primary: PrimarySecret::Passphrase(b"boot-pass".to_vec()),
            operator: None,
            recovery: None,
            node_x25519_seed: Some([0x44; 32]),
            beacon_seed: Some([0x55; 32]),
            sas: None,
        },
        &mut entropy,
        &params,
        &params,
        &mut NoClaim,
    )
    .unwrap_err();
    assert!(err.contains("meshsetup create") && err.contains("staged"), "{err}");
    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    assert!(read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        b"boot-pass",
        &params,
    )
    .is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[allow(clippy::too_many_arguments)]
fn write_canonical_staged_state(
    root: &Path,
    domain: &str,
    kind: &str,
    ca_seed: &[u8; 32],
    issuer_id: [u8; 16],
    kid: u16,
    epoch: u16,
    psk: &[u8; 32],
    server_seed: &[u8; 32],
    beacon_seed: &[u8; 32],
    serial: u64,
) -> ([u8; 32], [u8; 32], [u8; 16], String) {
    let ca_pub = DalekEd25519.pubkey_from_seed(ca_seed);
    let server_pub = X25519.pubkey_from_secret(server_seed);
    let server_node = node_id_from_pubkey(&server_pub);
    let dir = root.join(format!("adm/mesh/{domain}"));
    fs::create_dir_all(dir.join("peers")).unwrap();
    let pin = RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer_id).unwrap(),
            kid: KeyId::new(kid).unwrap(),
            ed25519_pub: ca_pub,
        },
    };
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: u16::MAX,
        static_x25519_pub: server_pub,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(beacon_seed),
        subject: Subject::Node,
    };
    let leaf = BundledCertificate::sign(fields, &Default::default(), ca_seed).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
    fs::write(dir.join("peers").join(format!("{}.cred", hex(&server_node))), &credential).unwrap();
    let crl = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: epoch }
        .sign(&pin, &Default::default(), &[], ca_seed)
        .unwrap();
    fs::write(dir.join("revoked.roar"), &crl).unwrap();
    if kind == "authority" {
        fs::write(dir.join("ca.key"), format!("{}\n", hex(ca_seed))).unwrap();
    }
    fs::write(dir.join("ca.pub"), format!("{}\n", hex(&ca_pub))).unwrap();
    fs::write(dir.join("dom.psk"), format!("{}\n", hex(psk))).unwrap();
    fs::write(dir.join("server.x25519"), format!("{}\n", hex(server_seed))).unwrap();
    fs::write(dir.join("server.ed25519"), format!("{}\n", hex(beacon_seed))).unwrap();
    let state = format!(
        "kind={kind}\ndomain={domain}\nissuer={}\nkid={kid}\nepoch={epoch}\nendpoint=10.0.0.2\nport=17010\nnic=\nuser=glenda\nuid=1000\ngroups=0,1\nfirst_node=\nfirst_vault=0\nserver_node={}\n",
        hex(&issuer_id),
        hex(&server_node),
    );
    fs::write(dir.join("state"), state).unwrap();
    (ca_pub, server_pub, server_node, hex(&credential))
}

fn config_join(device: &str, bundle: &str, root_ca: &str) -> String {
    format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.join = {{
            enable = true;
            rootCaPub = "{root_ca}";
            enrollmentMethod = "offline-bundle";
            bundleFile = "{bundle}";
          }};
          boot.nvram.partition = "{device}";
          system.stateVersion = "2026.12";
        }}"#
    )
}

#[test]
fn genesis_join_seals_canonical_staged_identity_against_pinned_root() {
    let dir = temp_dir("genjoin");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ca_seed = [0x66u8; 32];
    let issuer_id = [0x44u8; 16];
    let server_seed = [0x77u8; 32];
    let beacon_seed = [0x88u8; 32];
    let psk = [0xaa; 32];
    let (ca_pub, server_pub, server_node, cred_hex) = write_canonical_staged_state(
        &root,
        "acme.r9",
        "joined",
        &ca_seed,
        issuer_id,
        1,
        1,
        &psk,
        &server_seed,
        &beacon_seed,
        7,
    );
    let bundle = dir.join("approved.r9join");
    let config = dir.join("configuration.nix");
    let cfg = config_join(device.to_str().unwrap(), bundle.to_str().unwrap(), &hex(&ca_pub));
    fs::write(&config, &cfg).unwrap();
    let evaluated = evaluate(&cfg);
    let paths = GenesisPaths::for_root(&root);
    let inputs = GenesisInputs {
        primary: PrimarySecret::PlatformSeed([0x12; 32]),
        operator: None,
        recovery: None,
        node_x25519_seed: Some([0x91; 32]),
        beacon_seed: Some([0x92; 32]),
        sas: None,
    };
    let mut entropy = DeterministicEntropy::from_label(b"genjoin");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed);
    let mut claim = NoClaim;
    let report = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &paths,
        &inputs,
        &mut entropy,
        &params,
        &params,
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.scenario, "2");
    assert_eq!(report.cert_serial, Some(7));
    assert_eq!(report.root_ca_pub, hex(&ca_pub));

    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (_seq, plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        &[0x12; 32],
        &params,
    )
    .unwrap();
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!(
        "key proto=mesh_ca dom=acme.r9 kid=1 epoch=1 pub={} issuer={}",
        hex(&ca_pub),
        hex(&issuer_id)
    )), "{text}");
    assert!(text.contains(&format!("!psk={}", hex(&psk))), "{text}");
    assert!(text.contains(&format!(
        "key proto=mesh_id role=server dom=acme.r9 issuer={} kid=1 serial=7 cred={cred_hex} !priv={} !sign={}",
        hex(&issuer_id),
        hex(&server_seed),
        hex(&beacon_seed)
    )), "{text}");
    assert!(!text.contains(" cert="), "legacy certificate ctl line rejected");
    assert!(text.contains(&format!("node={}", hex(&server_node))), "{text}");
    assert!(text.contains(&format!("rs={}", hex(&server_pub))), "{text}");

    // Wrong pinned root refuses before sealing anything.
    let dir2 = temp_dir("genjoin-bad");
    let root2 = dir2.join("root");
    fs::create_dir_all(&root2).unwrap();
    let device2 = dir2.join("r9nvram");
    nvram_file(&device2);
    let bad = "00".repeat(32);
    let config2 = dir2.join("configuration.nix");
    let bundle2 = dir2.join("approved.r9join");
    let cfg2 = config_join(device2.to_str().unwrap(), bundle2.to_str().unwrap(), &bad);
    fs::write(&config2, &cfg2).unwrap();
    let evaluated2 = evaluate(&cfg2);
    let mut entropy2 = DeterministicEntropy::from_label(b"genjoin-bad");
    let err = run_genesis(
        &evaluated2.spec,
        config2.to_str().unwrap(),
        &GenesisPaths::for_root(&root),
        &GenesisInputs {
            primary: PrimarySecret::PlatformSeed([0x12; 32]),
            operator: None,
            recovery: None,
            node_x25519_seed: Some(server_seed),
            beacon_seed: Some(beacon_seed),
            sas: None,
        },
        &mut entropy2,
        &params,
        &params,
        &mut NoClaim,
    )
    .unwrap_err();
    assert!(err.contains("root") || err.contains("refused") || err.contains("mismatch"), "{err}");
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&dir2).unwrap();
}

#[test]
fn interactive_sas_is_eight_hex_matching_the_installer_fingerprint() {
    let ca = [0x11u8; 32];
    let x = [0x22u8; 32];
    let ed = [0x33u8; 32];
    let a = interactive_sas("acme.r9", &ca, &x, &ed);
    let b = interactive_sas("acme.r9", &ca, &x, &ed);
    assert_eq!(a, b);
    let digits: String = a.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    assert_eq!(digits.len(), 8, "{a}");
    assert_ne!(a, interactive_sas("other.r9", &ca, &x, &ed));
}

#[test]
fn notepg_term_writes_term_note_to_the_pid_path() {
    let dir = temp_dir("notepg");
    let pid_dir = dir.join("42");
    fs::create_dir_all(&pid_dir).unwrap();
    fs::write(pid_dir.join("notepg"), "").unwrap();
    send_term_note(dir.to_str().unwrap(), 42).unwrap();
    assert_eq!(fs::read_to_string(pid_dir.join("notepg")).unwrap(), "term\n");
    fs::remove_dir_all(&dir).unwrap();
}

struct RecordingLink {
    asked: std::cell::RefCell<Vec<String>>,
    replies: std::cell::RefCell<std::collections::VecDeque<String>>,
}
impl RecordingLink {
    fn new(replies: &[&str]) -> Self {
        Self {
            asked: std::cell::RefCell::new(Vec::new()),
            replies: std::cell::RefCell::new(replies.iter().map(|s| (*s).to_owned()).collect()),
        }
    }
}
impl SupervisorLink for RecordingLink {
    fn posted(&self) -> bool {
        true
    }
    fn rpc(&self, command: &str) -> Result<String, String> {
        self.asked.borrow_mut().push(command.to_owned());
        self.replies
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| format!("unexpected rpc {command}"))
    }
}

fn agent_config(domain: &str) -> String {
    format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "{domain}"; }};
          mesh.join = {{
            enable = true;
            rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";
          }};
          system.stateVersion = "2026.12";
        }}"#
    )
}

#[test]
fn agent_stages_tests_probes_confirms_and_never_switches() {
    let dir = temp_dir("agent");
    let root = dir.join("root");
    fs::create_dir_all(root.join("cfg/r9")).unwrap();
    let config_path = dir.join("nodes.nix");
    fs::write(&config_path, agent_config("acme.r9")).unwrap();
    // The CRL probe exists so the health gate passes.
    let crl = root.join("n/dom/acme.r9/revoked.roar");
    fs::create_dir_all(crl.parent().unwrap()).unwrap();
    fs::write(&crl, b"crl").unwrap();
    // A generation is active, so the watchdog target exists.
    let link = RecordingLink::new(&[
        "gen=gen-0001 kept=0 stopped=0 reloaded=0 started=0 session_pending=0 watchdog=60s revert_to=gen-0001",
        "confirmed gen=gen-0001",
    ]);
    let gen_root = r9_rebuild::generation::GenerationRoot::new(&root);
    // Seed gen-0001 as current (empty manifest is not required for the probe; active digest falls back).
    fs::write(root.join("cfg/r9/current"), "gen-0001\n").unwrap();
    let staged = r9_rebuild::agent::try_stage_and_verify_with(
        config_path.to_str().unwrap(),
        "x86_64",
        root.to_str().unwrap(),
        &link,
        std::time::Duration::from_millis(0),
    )
    .unwrap();
    assert_eq!(staged, Some("gen-0001".to_owned()));
    let asked = link.asked.borrow().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].starts_with("TEST gen-0001 60"), "{asked:?}");
    assert_eq!(asked[1], "CONFIRM");
    assert!(asked.iter().all(|rpc| !rpc.starts_with("SWITCH")), "lockout rule: never SWITCH");
    let _ = gen_root;

    // A failed probe does not CONFIRM, so the 60s watchdog reverts.
    fs::remove_file(&crl).unwrap();
    let dir2 = temp_dir("agent2");
    let root2 = dir2.join("root");
    fs::create_dir_all(&root2).unwrap();
    let config2 = dir2.join("nodes.nix");
    fs::write(&config2, agent_config("acme.r9")).unwrap();
    let link2 = RecordingLink::new(&[
        "gen=gen-0001 kept=0 stopped=0 reloaded=0 started=0 session_pending=0 watchdog=60s revert_to=gen-0001",
    ]);
    let err = r9_rebuild::agent::try_stage_and_verify_with(
        config2.to_str().unwrap(),
        "x86_64",
        root2.to_str().unwrap(),
        &link2,
        std::time::Duration::from_millis(0),
    )
    .unwrap_err();
    assert!(err.contains("revoked.roar"), "{err}");
    let asked2 = link2.asked.borrow().clone();
    assert_eq!(asked2.len(), 1, "{asked2:?}");
    assert!(asked2[0].starts_with("TEST "), "{asked2:?}");
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&dir2).unwrap();
}


#[test]
fn boot_string_pairs_fill_only_absent_flags() {
    let env = |name: &str| match name {
        "r9_config" => Some("/cfg/r9/boot.nix".to_owned()),
        "r9_nvram" => Some("/dev/sdC0/r9nvram".to_owned()),
        "r9_generation" => Some("gen-0007".to_owned()),
        _ => None,
    };
    let (config, generation, nvram) =
        r9_rebuild::boot_string_defaults(None, None, None, env);
    assert_eq!(config.as_deref(), Some("/cfg/r9/boot.nix"));
    assert_eq!(generation.as_deref(), Some("gen-0007"));
    assert_eq!(nvram.as_deref(), Some("/dev/sdC0/r9nvram"));
    let (config, generation, nvram) = r9_rebuild::boot_string_defaults(
        Some("/explicit.nix".to_owned()),
        Some("gen-0001".to_owned()),
        Some("/explicit/nvram".to_owned()),
        env,
    );
    assert_eq!(config.as_deref(), Some("/explicit.nix"));
    assert_eq!(generation.as_deref(), Some("gen-0001"));
    assert_eq!(nvram.as_deref(), Some("/explicit/nvram"));
}

#[test]
fn genesis_join_requires_staged_state_and_ignores_legacy_files() {
    let dir = temp_dir("genlegacy");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let legacy_uri = "r9enroll://v1/AAAA";
    let token_file = dir.join("bootstrap.r9tok");
    fs::write(&token_file, format!("{legacy_uri}\n")).unwrap();
    let config = dir.join("configuration.nix");
    let cfg = format!(
        r#"{{ ... }}:
        {{
          networking = {{ sysname = "gpu04"; domain = "acme.r9"; }};
          mesh.join = {{
            enable = true;
            rootCaPub = "{}";
            enrollmentMethod = "token-file";
            tokenFile = "{}";
          }};
          boot.nvram.partition = "{}";
          system.stateVersion = "2026.12";
        }}"#,
        "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091",
        token_file.display(),
        device.display()
    );
    fs::write(&config, &cfg).unwrap();
    let evaluated = evaluate(&cfg);
    let mut entropy = DeterministicEntropy::from_label(b"genlegacy");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed);
    let err = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &GenesisPaths::for_root(&root),
        &GenesisInputs {
            primary: PrimarySecret::PlatformSeed([0x12; 32]),
            operator: None,
            recovery: None,
            node_x25519_seed: Some([0x61; 32]),
            beacon_seed: Some([0x71; 32]),
            sas: None,
        },
        &mut entropy,
        &params,
        &params,
        &mut NoClaim,
    )
    .unwrap_err();
    assert!(err.contains("staged") && err.contains("meshsetup join"), "{err}");
    assert!(token_file.exists(), "unused legacy token file is left untouched");

    let bundle = dir.join("approved.r9join");
    let mut legacy_bundle = Vec::new();
    legacy_bundle.extend_from_slice(b"R9QR1");
    legacy_bundle.extend_from_slice(&[0u8; 64]);
    fs::write(&bundle, &legacy_bundle).unwrap();
    let cfg = config_join(device.to_str().unwrap(), bundle.to_str().unwrap(), &"11".repeat(32));
    fs::write(&config, &cfg).unwrap();
    let evaluated = evaluate(&cfg);
    let mut entropy2 = DeterministicEntropy::from_label(b"genlegacy-offline");
    let err = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &GenesisPaths::for_root(&root),
        &GenesisInputs {
            primary: PrimarySecret::PlatformSeed([0x12; 32]),
            operator: None,
            recovery: None,
            node_x25519_seed: Some([0x61; 32]),
            beacon_seed: Some([0x71; 32]),
            sas: None,
        },
        &mut entropy2,
        &params,
        &params,
        &mut NoClaim,
    )
    .unwrap_err();
    assert!(err.contains("staged") && err.contains("meshsetup join"), "{err}");
    assert!(bundle.exists(), "unused legacy bundle is left untouched");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn launch_base_rc_starts_factotum_and_optional_r9_cc_before_activation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(5).unwrap();
    let termrc = fs::read_to_string(root.join("xtask/fixtures/root/rc/launch-base/termrc")).unwrap();
    let cpurc = fs::read_to_string(root.join("xtask/fixtures/root/rc/launch-base/cpurc")).unwrap();
    for (name, text) in [("termrc", &termrc), ("cpurc", &cpurc)] {
        let factotum = text.find("/bin/factotum").unwrap_or_else(|| panic!("{name}: /bin/factotum"));
        let cc = text.find("/bin/r9-cc /dev/virtio-ports/cc").unwrap_or_else(|| panic!("{name}: r9-cc"));
        let device = text.find("/dev/virtio-ports/cc").unwrap();
        assert!(device <= cc, "{name}: r9-cc names the virtio port");
        let activation = text
            .find("r9_activate")
            .or_else(|| text.find("/bin/r9-rebuild boot-activate"))
            .unwrap_or_else(|| panic!("{name}: activation"));
        assert!(factotum < activation, "{name}: factotum runs before the unsealing/activation");
        assert!(cc < activation, "{name}: r9-cc is started before activation");
    }
    assert!(termrc.contains("r9_activate"), "termrc keeps the shared prologue");
    assert!(!termrc.contains("/bin/r9-rebuild boot-activate"), "only r9_activate starts boot-activate");
    assert!(termrc.trim_end().ends_with("exec rc -i"), "termrc ends in rc -i");
    assert!(cpurc.contains("r9_activate"), "cpurc uses the shared prologue too");
}
