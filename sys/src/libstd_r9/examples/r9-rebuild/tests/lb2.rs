//! LB-2 pins: boot unsealing, key genesis, fleet agent and the CLI remainder.

use std::fs;
use std::path::{Path, PathBuf};

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, RoaringCrl,
    SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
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
fn genesis_1a_mints_dual_authority_seals_vaults_patches_config_and_starts_crl_seq_1() {
    let dir = temp_dir("gen1a");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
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
    assert_eq!(report.operator_seq, Some(1));
    assert_eq!(report.root_ca_pub.len(), 64);

    // rootCaPub is patched losslessly into the config.
    let patched = fs::read_to_string(&config).unwrap();
    assert!(patched.contains(&format!("rootCaPub = \"{}\"", report.root_ca_pub)), "{patched}");
    assert!(patched.contains("mode = \"company-seed\""));

    // Primary vault: canonical factotum lines, root private seed absent.
    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (seq, plain) =
        read_latest_vault_record_with_params(&mut store, VaultKind::PrimaryNodeKeys, &[0x11; 32], &params)
            .unwrap();
    assert_eq!(seq, 1);
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!(
        "key proto=mesh_ca dom=acme.r9 kid=1 epoch=1 pub={}",
        report.root_ca_pub
    )));
    assert!(text.contains("key proto=mesh_peer dom=acme.r9 !psk="));
    assert!(text.contains("key proto=mesh_id dom=acme.r9"));
    assert!(text.contains("cert="));
    // kid=1 !signpriv never appears in the primary vault or on disk in clear.
    assert!(!text.contains("!signpriv="));

    // Operator sub-vault: kid=2 !signpriv.
    let (oseq, oplain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        b"operator-pass",
        &op_params,
    )
    .unwrap();
    assert_eq!(oseq, 1);
    let otext = String::from_utf8(oplain.to_vec()).unwrap();
    assert!(otext.contains("key proto=mesh_ca dom=acme.r9 kid=2"));
    assert!(otext.contains("!signpriv="));

    // Recovery bundle is encrypted at rest and holds kid=1's seed.
    let recovery = fs::read(paths.resolve("/cfg/r9/root-kid1.recovery")).unwrap();
    assert!(!String::from_utf8_lossy(&recovery).contains("kid=1 seed="));
    let plain_recovery = unseal_recovery_bundle(b"recovery-pass", &recovery, &op_params).unwrap();
    let rtext = String::from_utf8(plain_recovery.to_vec()).unwrap();
    assert!(rtext.contains("kid=1 seed="), "the recovery bundle carries kid=1's seed");

    // CRL starts at crl_seq = 1 signed by kid=1 under the new root.
    let crl_path = paths.resolve("/n/dom/acme.r9/revoked.roar");
    let raw = fs::read(&crl_path).unwrap();
    let mut pubkey = [0u8; 32];
    for (i, slot) in pubkey.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&report.root_ca_pub[2 * i..2 * i + 2], 16).unwrap();
    }
    let (header, _, _) =
        SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &hash_auth_domain("acme.r9"), 0, |k| {
            (k == 1).then_some(pubkey)
        })
        .unwrap();
    assert_eq!(header.crl_seq(), 1);
    fs::remove_dir_all(&dir).unwrap();
}

struct NoClaim;
impl EnrollClaim for NoClaim {
    fn claim(&mut self, _endpoint: &str, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
        Err("no claim expected".to_owned())
    }
}

#[test]
fn genesis_1b_mints_full_stack_mesh_cert_and_seals_under_passphrase() {
    let dir = temp_dir("gen1b");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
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
    let mut ca = [0u8; 32];
    for (i, slot) in ca.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&report.root_ca_pub[2 * i..2 * i + 2], 16).unwrap();
    }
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
    let cert_hex = text
        .split(" cert=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .expect("cert= in the mesh_id line");
    let raw = hex_decode(cert_hex).unwrap();
    let cert = MeshCert::from_bytes(&raw).unwrap();
    assert_eq!(cert.cert_flags & 0x07, 0x07, "NODE|USER|AUTHORITY");
    assert_eq!(cert.groups_mask(), u64::MAX);
    assert_eq!(cert.static_x25519_pub, X25519.pubkey_from_secret(&[0x44; 32]));
    assert_eq!(cert.issuer_key_id(), 1);
    cert.verify_chain(
        &DalekEd25519,
        &RoaringCrl::default(),
        &crypto::cert::InlineAuthorityDir {
            root_kid: 1,
            root_ed25519_pub: ca,
            delegated: None,
        },
        &hash_auth_domain("solo.r9"),
        CertFlags::NODE | CertFlags::USER | CertFlags::AUTHORITY,
        1,
        Some(&X25519.pubkey_from_secret(&[0x44; 32])),
    )
    .expect("the full-stack cert verifies under kid=1");
    fs::remove_dir_all(&dir).unwrap();
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn base64url_nopad(bytes: &[u8]) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let mut acc = 0u32;
    let mut bits = 0u8;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            out.push(ALPHA[((acc >> bits) & 0x3f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHA[((acc << (6 - bits)) & 0x3f) as usize] as char);
    }
    out
}

fn lp(s: &str) -> Vec<u8> {
    let mut out = vec![s.len() as u8];
    out.extend_from_slice(s.as_bytes());
    out
}

fn offline_invite_uri(
    domain: &str,
    ca_seed: &[u8; 32],
    ca_kid: u16,
    user_cert: &MeshCert,
    edge_cert: &MeshCert,
    psk: &[u8; 32],
) -> String {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"R9QR1");
    raw.push(0x02); // offline bundle
    raw.extend_from_slice(&ca_kid.to_le_bytes());
    raw.extend_from_slice(&DalekEd25519.pubkey_from_seed(ca_seed));
    raw.extend_from_slice(&lp(domain));
    raw.extend_from_slice(&user_cert.to_bytes());
    raw.extend_from_slice(&edge_cert.to_bytes());
    raw.extend_from_slice(&lp("tcp!10.0.0.2!564"));
    raw.extend_from_slice(psk);
    format!("r9enroll://v1/{}", base64url_nopad(&raw))
}

#[allow(clippy::too_many_arguments)]
fn mint_cert(
    ca_seed: &[u8; 32],
    dom: &str,
    public: &[u8; 32],
    serial: u32,
    uid: u32,
    groups: u64,
    flags: u8,
    kid: u16,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = node_id_from_pubkey(public);
    cert.static_x25519_pub = *public;
    cert.sign_in_place(&DalekEd25519, ca_seed);
    cert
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
fn genesis_join_verifies_offline_bundle_against_pinned_root_and_seals_vault() {
    let dir = temp_dir("genjoin");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ca_seed = [0x66u8; 32];
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    let node_seed = [0x77u8; 32];
    let beacon_seed = [0x88u8; 32];
    let node_pub = X25519.pubkey_from_secret(&node_seed);
    let edge_seed = [0x99u8; 32];
    let edge_pub = X25519.pubkey_from_secret(&edge_seed);
    let psk = [0xaa; 32];
    let user_cert = mint_cert(
        &ca_seed,
        "acme.r9",
        &node_pub,
        7,
        1001,
        u64::MAX,
        CertFlags::NODE | CertFlags::USER,
        1,
    );
    let edge_cert =
        mint_cert(&ca_seed, "acme.r9", &edge_pub, 3, 0, u64::MAX, CertFlags::NODE, 1);
    let uri = offline_invite_uri("acme.r9", &ca_seed, 1, &user_cert, &edge_cert, &psk);
    let bundle = dir.join("approved.r9join");
    fs::write(&bundle, format!("{uri}\n")).unwrap();
    let config = dir.join("configuration.nix");
    fs::write(&config, config_join(device.to_str().unwrap(), bundle.to_str().unwrap(), &hex(&ca_pub)))
        .unwrap();
    let evaluated =
        evaluate(&config_join(device.to_str().unwrap(), bundle.to_str().unwrap(), &hex(&ca_pub)));
    let paths = GenesisPaths::for_root(&root);
    let inputs = GenesisInputs {
        primary: PrimarySecret::PlatformSeed([0x12; 32]),
        operator: None,
        recovery: None,
        node_x25519_seed: Some(node_seed),
        beacon_seed: Some(beacon_seed),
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

    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (_seq, plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        &[0x12; 32],
        &params,
    )
    .unwrap();
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!("pub={}", hex(&ca_pub))));
    assert!(text.contains(&format!("!psk={}", hex(&psk))));
    assert!(text.contains(&format!("!priv={}", hex(&node_seed))));
    assert!(text.contains(&format!("!sign={}", hex(&beacon_seed))));
    assert!(text.contains(&format!("cert={}", hex(&user_cert.to_bytes()))));

    // Wrong pinned root refuses before sealing anything.
    let dir2 = temp_dir("genjoin-bad");
    let root2 = dir2.join("root");
    fs::create_dir_all(&root2).unwrap();
    let device2 = dir2.join("r9nvram");
    nvram_file(&device2);
    let bad = "00".repeat(32);
    let config2 = dir2.join("configuration.nix");
    let bundle2 = dir2.join("approved.r9join");
    fs::write(&bundle2, uri).unwrap();
    fs::write(
        &config2,
        config_join(device2.to_str().unwrap(), bundle2.to_str().unwrap(), &bad),
    )
    .unwrap();
    let evaluated2 =
        evaluate(&config_join(device2.to_str().unwrap(), bundle2.to_str().unwrap(), &bad));
    let mut entropy2 = DeterministicEntropy::from_label(b"genjoin-bad");
    let err = run_genesis(
        &evaluated2.spec,
        config2.to_str().unwrap(),
        &GenesisPaths::for_root(&root2),
        &GenesisInputs {
            primary: PrimarySecret::PlatformSeed([0x12; 32]),
            operator: None,
            recovery: None,
            node_x25519_seed: Some(node_seed),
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

struct OnlineClaim {
    ca_seed: [u8; 32],
    token: [u8; 32],
    psk: [u8; 32],
    edge_seed: [u8; 32],
    endpoint: String,
    requests: Vec<[u8; 80]>,
}

impl EnrollClaim for OnlineClaim {
    fn claim(&mut self, endpoint: &str, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        assert_eq!(endpoint, self.endpoint);
        self.requests.push(*request);
        let local_pub: [u8; 32] = request[16..48].try_into().unwrap();
        let user_cert = mint_cert(
            &self.ca_seed,
            "acme.r9",
            &local_pub,
            11,
            1001,
            u64::MAX,
            CertFlags::NODE | CertFlags::USER,
            1,
        );
        let edge_pub = X25519.pubkey_from_secret(&self.edge_seed);
        let edge_cert =
            mint_cert(&self.ca_seed, "acme.r9", &edge_pub, 3, 0, u64::MAX, CertFlags::NODE, 1);
        let ca_pub = DalekEd25519.pubkey_from_seed(&self.ca_seed);
        let mut msg = [0u8; 13 + 32];
        msg[..13].copy_from_slice(b"r9 enroll psk");
        msg[13..].copy_from_slice(&local_pub);
        let pad = crypto::mac::blake3_keyed(&self.token, &msg);
        let mut wrapped = [0u8; 32];
        for i in 0..32 {
            wrapped[i] = self.psk[i] ^ pad[i];
        }
        let mut out = vec![0u8; 532];
        out[0..5].copy_from_slice(b"R9EB1");
        out[5] = 0x02; // HAS_PSK
        out[6..8].copy_from_slice(&1u16.to_le_bytes());
        out[8..10].copy_from_slice(&1u16.to_le_bytes());
        out[10..12].copy_from_slice(&30u16.to_le_bytes());
        out[12..44].copy_from_slice(&ca_pub);
        out[44..196].copy_from_slice(&user_cert.to_bytes());
        out[196..348].copy_from_slice(&MeshCert::empty().to_bytes());
        out[348..500].copy_from_slice(&edge_cert.to_bytes());
        out[500..532].copy_from_slice(&wrapped);
        Ok(out)
    }
}

#[test]
fn genesis_join_token_file_claims_csr_verifies_r9eb1_and_unlinks_token() {
    let dir = temp_dir("gentoken");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let device = dir.join("r9nvram");
    nvram_file(&device);
    let ca_seed = [0x21u8; 32];
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    let token = [0x31u8; 32];
    let psk = [0x41u8; 32];
    let edge_seed = [0x51u8; 32];
    let edge_pub = X25519.pubkey_from_secret(&edge_seed);
    let edge_node_id = node_id_from_pubkey(&edge_pub);
    let endpoint = "tcp!10.0.0.2!564";
    let mut raw = Vec::new();
    raw.extend_from_slice(b"R9QR1");
    raw.push(0x01); // online ticket
    raw.extend_from_slice(&1u16.to_le_bytes());
    raw.extend_from_slice(&ca_pub);
    raw.extend_from_slice(&lp("acme.r9"));
    raw.extend_from_slice(&edge_node_id);
    raw.extend_from_slice(&edge_pub);
    raw.extend_from_slice(&token);
    raw.extend_from_slice(&lp("tcp!10.0.0.2!565"));
    raw.extend_from_slice(&lp(endpoint));
    let uri = format!("r9enroll://v1/{}", base64url_nopad(&raw));
    let token_file = dir.join("bootstrap.r9tok");
    fs::write(&token_file, format!("{uri}\n")).unwrap();
    let node_seed = [0x61u8; 32];
    let beacon_seed = [0x71u8; 32];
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
        hex(&ca_pub),
        token_file.display(),
        device.display()
    );
    fs::write(&config, &cfg).unwrap();
    let evaluated = evaluate(&cfg);
    let mut claim = OnlineClaim {
        ca_seed,
        token,
        psk,
        edge_seed,
        endpoint: endpoint.to_owned(),
        requests: Vec::new(),
    };
    let mut entropy = DeterministicEntropy::from_label(b"gentoken");
    let params = KdfParams::reduced_for_tests(UnlockPolicy::PlatformSeed);
    let report = run_genesis(
        &evaluated.spec,
        config.to_str().unwrap(),
        &GenesisPaths::for_root(&root),
        &GenesisInputs {
            primary: PrimarySecret::PlatformSeed([0x12; 32]),
            operator: None,
            recovery: None,
            node_x25519_seed: Some(node_seed),
            beacon_seed: Some(beacon_seed),
            sas: None,
        },
        &mut entropy,
        &params,
        &params,
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.cert_serial, Some(11));
    assert_eq!(claim.requests.len(), 1);
    assert_eq!(&claim.requests[0][16..48], &X25519.pubkey_from_secret(&node_seed));
    assert!(!token_file.exists(), "single-use token file is unlinked after the claim");
    let mut store = r9_rebuild::nvram::FileBlockStore::open(device.to_str().unwrap()).unwrap();
    let (_seq, plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        &[0x12; 32],
        &params,
    )
    .unwrap();
    let text = String::from_utf8(plain.to_vec()).unwrap();
    assert!(text.contains(&format!("!psk={}", hex(&psk))));
    assert!(text.contains(&format!("node={}", hex(&edge_node_id))));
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
