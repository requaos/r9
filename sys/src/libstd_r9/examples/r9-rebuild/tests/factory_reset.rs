//! WS-D transactional factory reset: pre-erasure validation, complete NVRAM
//! erasure, real partition/format output, populated-node reinstall,
//! power-loss injection, activation promotion, and normal-command regression.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;
use r9_nixcfg::schema::UnlockPolicy;
use r9_nixcfg::{StdFsLoader, evaluate_node_config};
use r9_pkgstore::{
    PkgArch, PkgIndex, PkgRecord, SourceTree, TreeEntry, blake3_hash, blake3_hex, encode_hex,
    public_key_from_seed, resolve_generation_packages, catalog,
};
use r9_rebuild::bootstrap::{
    EnrollClaim, GenesisInputs, GenesisPaths, PrimarySecret, run_genesis,
};
use r9_rebuild::extents::BoardExtents;
use r9_rebuild::factory::{
    FactoryResetRequest, RESET_STATE_REL, ResetPhase, boot_activation_plan,
    factory_recovery_required,
    factory_reset_pending, parse_pkgs_verified, promote_factory_reset_after_activation,
    read_install_complete, read_reset_state, record_factory_reset_activation_failure,
    report_lines, run_factory_reset_with, verify_stage,
};
use r9_rebuild::generation::GenerationRoot;
use r9_rebuild::gpt::gpt_entries;
use r9_rebuild::nvram::{
    BlockStore, DeterministicEntropy, FileBlockStore, KdfParams, MemoryBlockStore,
    NVRAM_REGION_LEN, VaultKind, VaultSlot, commit_vault_record, erase_nvram,
    read_latest_vault_record_with_params, slot_sequence,
};
use r9_rebuild::partition::{
    DiskLayout, PlannedPartition, encode_plan9_table, format_layout, parse_plan9_table,
    plan_disk_layout, plan_disk_layout_with_extents, validate_layout_with_extents,
};
use r9_rebuild::storage::{FaultStorage, HostStorage, MemStorage, ResetStage};
use r9_rebuild::supervisor::StatusReport;
use r9_rebuild::{CliCommand, parse_cli, run_cli};

const PKG_SEED: [u8; 32] = [0x42u8; 32];
const OLD_SECRET: &[u8] = b"old-node-passphrase";
const OLD_OPERATOR_SECRET: &[u8] = b"old-operator-passphrase";
const NEW_SECRET: &[u8] = b"new-node-passphrase";
const DISK_SIZE: u64 = 200 * 1024 * 1024;

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "r9-factory-{label}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        seq
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn pkg_pubkey_hex() -> String {
    encode_hex(&public_key_from_seed(&PKG_SEED))
}

fn hardware_text(arch: &str, nvram_path: &Path, unlock_policy: &str) -> String {
    format!(
        r#"{{ config, lib, ... }}:
{{
  system.arch = "{arch}";
  boot.nvram.partition = "{}";
  boot.nvram.unlockPolicy = "{unlock_policy}";
}}
"#,
        nvram_path.display()
    )
}

fn config_text(root_ca: &str, source_trees: bool) -> String {
    let sources = if source_trees {
        "  environment.sourceTrees = [ \"r9-fonts\" ];\n"
    } else {
        ""
    };
    format!(
        r#"{{ config, lib, ... }}:
{{
  imports = [ ./hardware.nix ];
  networking = {{ sysname = "reset01"; domain = "glenda.r9"; }};
  mesh.authority = {{
    enable = true;
    mode = "standalone";
    rootCaPub = "{root_ca}";
  }};
  services.venti.enable = false;
  services.fossil = {{
    enable = true;
    partition = "/dev/sdC0/fossil";
    ventiTarget = "discover";
  }};
  services.cpu.enable = false;
  services.webfs.enable = false;
  mesh.discover.enable = false;
{sources}  system.stateVersion = "2026.12";
}}
"#
    )
}

struct StageFixture {
    stage: PathBuf,
    config: PathBuf,
    index: PathBuf,
    manifest: PathBuf,
    expected_manifest: String,
    config_text: String,
    hardware_text: String,
}

fn catalog_record(name: &str) -> Option<&'static r9_nixcfg::pkgs::PackageRecord> {
    catalog().iter().find(|record| record.name == name)
}

fn build_stage(dir: &Path, arch: &str, nvram_path: &Path, source_trees: bool) -> StageFixture {
    fs::create_dir_all(dir.join("pkgs-store")).unwrap();
    let hardware = hardware_text(arch, nvram_path, "passphrase");
    let config = config_text(&pkg_pubkey_hex(), source_trees);
    fs::write(dir.join("hardware.nix"), &hardware).unwrap();
    fs::write(dir.join("configuration.nix"), &config).unwrap();
    let config_path = dir.join("configuration.nix");
    let evaluated =
        evaluate_node_config(&StdFsLoader, config_path.to_str().unwrap(), arch).expect("stage config");
    let pkg_arch = PkgArch::from_node_arch(evaluated.spec.arch);

    let mut names = BTreeSet::new();
    for name in &evaluated.spec.initrd.packages {
        names.insert(name.clone());
    }
    for name in &evaluated.spec.environment.system_packages {
        names.insert(name.clone());
    }
    for name in &evaluated.spec.environment.source_trees {
        names.insert(name.clone());
    }
    let mut records = Vec::new();
    for name in &names {
        let is_source = evaluated.spec.environment.source_trees.contains(name);
        if is_source {
            let tree = SourceTree::new(vec![TreeEntry::file(
                "README.txt",
                0o644,
                format!("source tree for {name}\n").into_bytes(),
            )])
            .unwrap();
            let bytes = tree.encode();
            let score = blake3_hash(&bytes);
            fs::write(dir.join("pkgs-store").join(encode_hex(&score)), &bytes).unwrap();
            records.push(PkgRecord::new(
                name.clone(),
                "1.0.0",
                pkg_arch,
                score,
                "source",
                Vec::new(),
                encode_hex(&score),
            ));
        } else {
            let bytes = format!("binary blob for {name} v1\n").into_bytes();
            let score = blake3_hash(&bytes);
            fs::write(dir.join("pkgs-store").join(encode_hex(&score)), &bytes).unwrap();
            let bins = catalog_record(name)
                .map(|record| record.bins.iter().map(|bin| (*bin).to_owned()).collect())
                .unwrap_or_default();
            records.push(PkgRecord::new(
                name.clone(),
                "1.0.0",
                pkg_arch,
                score,
                "system",
                bins,
                "",
            ));
        }
    }
    let index = PkgIndex::new(pkg_arch, 1_700_000_000, records)
        .unwrap()
        .signed(&PKG_SEED)
        .unwrap();
    let index_bytes = index.encode().unwrap().into_bytes();
    fs::write(dir.join("pkgs.idx"), &index_bytes).unwrap();
    let resolved = resolve_generation_packages(&evaluated.spec, &index).unwrap();
    let mut lines: BTreeMap<String, ()> = BTreeMap::new();
    for pkg in resolved.all_packages() {
        let tree_root = if pkg.layer == "source" {
            pkg.tree_root.clone()
        } else if pkg.tree_root.is_empty() {
            "-".to_owned()
        } else {
            pkg.tree_root.clone()
        };
        let line = format!(
            "package={}\t{}\t{}\t{}\t{}",
            pkg.layer,
            pkg.name,
            pkg.version,
            pkg.score_hex(),
            tree_root
        );
        lines.insert(line, ());
    }
    let mut manifest = format!(
        "# r9-install pkgs.verified v1\narch={}\nindex_blake3={}\nindex_pubkey={}\n",
        pkg_arch.as_str(),
        blake3_hex(&index_bytes),
        pkg_pubkey_hex()
    );
    for line in lines.keys() {
        manifest.push_str(line);
        manifest.push('\n');
    }
    fs::write(dir.join("pkgs.verified"), &manifest).unwrap();
    StageFixture {
        stage: dir.to_path_buf(),
        config: dir.join("configuration.nix"),
        index: dir.join("pkgs.idx"),
        manifest: dir.join("pkgs.verified"),
        expected_manifest: manifest,
        config_text: config,
        hardware_text: hardware,
    }
}

fn rewrite_manifest_index_digest(stage: &Path) {
    let path = stage.join("pkgs.verified");
    let text = fs::read_to_string(&path).unwrap();
    let index = fs::read(stage.join("pkgs.idx")).unwrap();
    let digest = blake3_hex(&index);
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with("index_blake3=") {
            out.push_str(&format!("index_blake3={digest}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    fs::write(path, out).unwrap();
}

fn nvram_file(path: &Path) {
    fs::write(path, []).unwrap();
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_len(NVRAM_REGION_LEN).unwrap();
}

fn seal_old_vaults(nvram: &Path) {
    nvram_file(nvram);
    let mut store = FileBlockStore::open(nvram.to_str().unwrap()).unwrap();
    let pass_params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let mut entropy = DeterministicEntropy::from_label(b"old-primary-vault");
    commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::Passphrase,
        OLD_SECRET,
        b"key proto=mesh_peer dom=old.r9 !psk=deadbeef\nkey proto=mesh_id dom=old.r9 !priv=oldsecret\n",
        &mut entropy,
        &pass_params,
    )
    .unwrap();
    let mut entropy = DeterministicEntropy::from_label(b"old-operator-vault");
    commit_vault_record(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::Passphrase,
        OLD_OPERATOR_SECRET,
        b"key proto=mesh_ca dom=old.r9 kid=1 !signpriv=oldoperatorsign\n",
        &mut entropy,
        &pass_params,
    )
    .unwrap();
    // Trailing bytes beyond every header/slot, still inside the 4 MiB region.
    store.write_at(NVRAM_REGION_LEN - 64, b"old-trailing-ciphertext").unwrap();
    store.sync().unwrap();
}

fn write_root_file(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

struct StagedAuthority {
    ca_pub: [u8; 32],
    issuer_id: [u8; 16],
    cred_hex: String,
}

fn write_staged_authority(root: &Path, domain: &str) -> StagedAuthority {
    let ca_seed = [0x66u8; 32];
    let issuer_id = [0x44u8; 16];
    let server_seed = [0x77u8; 32];
    let beacon_seed = [0x88u8; 32];
    let psk = [0xaau8; 32];
    let serial = 1u64;
    let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
    let server_pub = X25519.pubkey_from_secret(&server_seed);
    let server_node = node_id_from_pubkey(&server_pub);
    let dir = root.join(format!("adm/mesh/{domain}"));
    fs::create_dir_all(dir.join("peers")).unwrap();
    let pin = RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer_id).unwrap(),
            kid: KeyId::new(1).unwrap(),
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
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&beacon_seed),
        subject: Subject::Node,
    };
    let leaf = BundledCertificate::sign(fields, &Default::default(), &ca_seed).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
    let cred_hex = encode_hex(&credential);
    fs::write(dir.join("peers").join(format!("{}.cred", encode_hex(&server_node))), &credential)
        .unwrap();
    let crl = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: 1 }
        .sign(&pin, &Default::default(), &[], &ca_seed)
        .unwrap();
    fs::write(dir.join("revoked.roar"), &crl).unwrap();
    fs::write(dir.join("ca.key"), format!("{}\n", encode_hex(&ca_seed))).unwrap();
    fs::write(dir.join("ca.pub"), format!("{}\n", encode_hex(&ca_pub))).unwrap();
    fs::write(dir.join("dom.psk"), format!("{}\n", encode_hex(&psk))).unwrap();
    fs::write(dir.join("server.x25519"), format!("{}\n", encode_hex(&server_seed))).unwrap();
    fs::write(dir.join("server.ed25519"), format!("{}\n", encode_hex(&beacon_seed))).unwrap();
    let state = format!(
        "kind=authority\ndomain={domain}\nissuer={}\nkid=1\nepoch=1\nendpoint=10.0.0.2\nport=17010\nnic=\nuser=glenda\nuid=1000\ngroups=0,1\nfirst_node=\nfirst_vault=0\nserver_node={}\n",
        encode_hex(&issuer_id),
        encode_hex(&server_node),
    );
    fs::write(dir.join("state"), state).unwrap();
    StagedAuthority { ca_pub, issuer_id, cred_hex }
}

struct PopulatedNode {
    dir: PathBuf,
    root: PathBuf,
    stage: PathBuf,
    disk: PathBuf,
    nvram: PathBuf,
    old_snapshot: BTreeMap<String, Vec<u8>>,
    old_nvram: Vec<u8>,
    old_9fat_marker: Vec<u8>,
    old_fossil_marker: Vec<u8>,
    fixture: StageFixture,
}

fn snapshot_root(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, rel: &str, out: &mut BTreeMap<String, Vec<u8>>) {
        let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
        let Ok(entries) = fs::read_dir(&dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                walk(root, &child_rel, out);
            } else {
                out.insert(child_rel, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, "", &mut out);
    out
}

fn populated_node(label: &str, arch: &str) -> PopulatedNode {
    let dir = temp_dir(label);
    let root = dir.join("root");
    let stage = dir.join("stage");
    let disk = dir.join("disk.img");
    let nvram = dir.join("r9nvram");
    fs::create_dir_all(&root).unwrap();
    // 200 MiB sparse backing image.
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&disk)
        .unwrap();
    file.set_len(DISK_SIZE).unwrap();
    drop(file);
    seal_old_vaults(&nvram);
    let fixture = build_stage(&stage, arch, &nvram, true);
    // Populated existing node with old credentials, generations, and state.
    write_root_file(&root, "cfg/r9/current", b"gen-0001\n");
    let old_digest = "aa".repeat(32);
    let old_manifest = format!(
        "# version=1 gen=1 sysname=old01 domain=old.r9 arch={arch} nvram={} rootfs= kernel= digest={old_digest}\n",
        nvram.display()
    );
    write_root_file(&root, "cfg/r9/generations/gen-0001/service.manifest", old_manifest.as_bytes());
    write_root_file(&root, "cfg/r9/generations/gen-0002/service.manifest", old_manifest.as_bytes());
    write_root_file(&root, "cfg/r9/configuration.nix", b"old configuration\n");
    write_root_file(&root, "cfg/r9/hardware.nix", b"old hardware\n");
    write_root_file(&root, "cfg/r9/root-kid1.recovery", b"old recovery bundle");
    write_root_file(
        &root,
        "cfg/r9/install-complete",
        format!("R9INSTALL01\ngen-0001\n{old_digest}\n").as_bytes(),
    );
    write_root_file(&root, "adm/users", b"glenda:glenda:old\n");
    write_root_file(&root, "adm/mesh/glenda.r9/ca.key", b"old ca private key");
    write_root_file(&root, "adm/mesh/glenda.r9/dom.psk", b"old domain psk");
    write_root_file(&root, "adm/mesh/glenda.r9/server.x25519", b"old server key");
    write_root_file(&root, "adm/mesh/glenda.r9/revoked.roar", b"old crl");
    write_root_file(&root, "usr/glenda/private.txt", b"old user data");
    write_root_file(&root, "n/dom/old.r9/peers/client.cert", b"old cert");
    write_root_file(&root, "cfg/r9/wifi.secret", b"old wifi passphrase");
    write_root_file(&root, "srv/old-service", b"old service state");
    write_root_file(&root, "tmp/old.tmp", b"old temp file");
    // Preserved installer assets / gen-0000 recovery environment.
    write_root_file(&root, "n/9fat/plan9.ini", b"[menu]\nmenudefault=gen0000,3\n");
    write_root_file(&root, "cfg/r9/installer/gen-0000/info", b"installer generation");
    write_root_file(&root, "cfg/r9/generations/gen-0000/service.manifest", b"gen-0000 manifest\n");
    write_root_file(&root, "lib/install-base/rc/bin/r9-bootstrap", b"#!/bin/rc\n");
    write_root_file(&root, "lib/install-base/rc/bin/termrc", b"#!/bin/rc\nexec rc -i\n");
    write_root_file(&root, "lib/namespace", b"# namespace\n");
    write_root_file(&root, "rc/lib/rcmain", b"# rcmain\n");
    write_root_file(&root, "rc/bin/r9-bootstrap", b"#!/bin/rc\n");
    // Old disk contents: 9fat boot asset and old root marker in the future
    // fossil partition area.
    let layout = plan_disk_layout(DISK_SIZE, false, true);
    let fossil = layout.partition("fossil").unwrap();
    let old_9fat_marker = b"OLD-9FAT-BOOT-ASSET-PRESERVED".to_vec();
    let mut file = fs::OpenOptions::new().read(true).write(true).open(&disk).unwrap();
    use std::io::{Seek, SeekFrom, Write};
    file.seek(SeekFrom::Start(1024 * 1024)).unwrap();
    file.write_all(&old_9fat_marker).unwrap();
    let old_fossil_marker = b"OLD-FOSSIL-USER-DATA-MARKER".to_vec();
    file.seek(SeekFrom::Start(fossil.start_byte + 10 * 1024 * 1024)).unwrap();
    file.write_all(&old_fossil_marker).unwrap();
    file.seek(SeekFrom::Start(layout.partition("r9nvram").unwrap().start_byte)).unwrap();
    file.write_all(&[0x5a; 4096]).unwrap();
    drop(file);
    let old_snapshot = snapshot_root(&root);
    let old_nvram = fs::read(&nvram).unwrap();
    PopulatedNode {
        dir,
        root,
        stage,
        disk,
        nvram,
        old_snapshot,
        old_nvram,
        old_9fat_marker,
        old_fossil_marker,
        fixture,
    }
}

fn request(node: &PopulatedNode) -> FactoryResetRequest {
    FactoryResetRequest {
        stage_dir: node.stage.clone(),
        config: Some(node.fixture.config.clone()),
        root: node.root.clone(),
        disk: Some(node.disk.to_string_lossy().into_owned()),
        nvram: Some(node.nvram.to_string_lossy().into_owned()),
        pkg_pubkey: Some(pkg_pubkey_hex()),
        arch: "x86_64".to_owned(),
        yes: true,
        reboot: false,
    }
}

fn assert_old_intact(node: &PopulatedNode) {
    assert_eq!(snapshot_root(&node.root), node.old_snapshot, "old root changed");
    assert_eq!(fs::read(&node.nvram).unwrap(), node.old_nvram, "old NVRAM changed");
    let file = fs::File::open(&node.disk).unwrap();
    use std::io::{Read, Seek, SeekFrom};
    let mut file = file;
    let mut marker = vec![0u8; node.old_9fat_marker.len()];
    file.seek(SeekFrom::Start(1024 * 1024)).unwrap();
    file.read_exact(&mut marker).unwrap();
    assert_eq!(marker, node.old_9fat_marker, "old disk changed");
    let layout = plan_disk_layout(DISK_SIZE, false, true);
    let fossil = layout.partition("fossil").unwrap();
    let mut marker = vec![0u8; node.old_fossil_marker.len()];
    file.seek(SeekFrom::Start(fossil.start_byte + 10 * 1024 * 1024)).unwrap();
    file.read_exact(&mut marker).unwrap();
    assert_eq!(marker, node.old_fossil_marker, "old fossil data changed");
    assert!(node.root.join("cfg/r9/install-complete").exists());
    assert!(!node.root.join(RESET_STATE_REL).exists());
}

fn old_vault_still_opens(nvram: &Path) {
    let mut store = FileBlockStore::open(nvram.to_str().unwrap()).unwrap();
    let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let (seq, plain) =
        read_latest_vault_record_with_params(&mut store, VaultKind::PrimaryNodeKeys, OLD_SECRET, &params)
            .unwrap();
    assert!(seq >= 1);
    assert!(String::from_utf8_lossy(&plain).contains("oldsecret"));
}

#[test]
fn cli_parse_factory_reset_flags_and_requires_explicit_command() {
    let parsed = parse_cli(&args(&[
        "factory-reset",
        "--stage-dir",
        "/tmp/stage",
        "--root",
        "/n/target",
        "--disk",
        "/dev/sdC0/data",
        "--pkg-pubkey",
        &pkg_pubkey_hex(),
        "--arch",
        "aarch64",
        "--yes",
        "--no-reboot",
    ]))
    .unwrap();
    match parsed {
        CliCommand::FactoryReset {
            stage_dir,
            config,
            root,
            disk,
            nvram,
            pkg_pubkey,
            yes,
            arch,
            reboot,
        } => {
            assert_eq!(stage_dir, "/tmp/stage");
            assert_eq!(config, "/tmp/stage/configuration.nix");
            assert_eq!(root, "/n/target");
            assert_eq!(disk.as_deref(), Some("/dev/sdC0/data"));
            assert_eq!(nvram, None);
            assert_eq!(pkg_pubkey, Some(pkg_pubkey_hex()));
            assert!(yes);
            assert_eq!(arch, "aarch64");
            assert!(!reboot);
        }
        other => panic!("unexpected {other:?}"),
    }
    let parsed = parse_cli(&args(&[
        "factory-reset",
        "--config",
        "/tmp/cfg/configuration.nix",
        "--target-root",
        "/mnt/root",
        "--yes",
    ]))
    .unwrap();
    match parsed {
        CliCommand::FactoryReset { stage_dir, config, root, .. } => {
            assert_eq!(stage_dir, "/tmp/cfg");
            assert_eq!(config, "/tmp/cfg/configuration.nix");
            assert_eq!(root, "/mnt/root");
        }
        other => panic!("unexpected {other:?}"),
    }
    // Normal install remains its own non-destructive command.
    assert!(matches!(
        parse_cli(&args(&["install", "--config", "/c.nix", "--yes"])).unwrap(),
        CliCommand::Install { .. }
    ));
}

#[test]
fn stage_validation_rejects_every_bad_stage_without_touching_the_old_node() {
    // missing manifest
    let node = populated_node("missing-manifest", "x86_64");
    fs::remove_file(&node.stage.join("pkgs.verified")).unwrap();
    let error = run_cli(&args(&[
        "factory-reset",
        "--stage-dir",
        node.stage.to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
        "--disk",
        node.disk.to_str().unwrap(),
        "--pkg-pubkey",
        &pkg_pubkey_hex(),
        "--yes",
        "--no-reboot",
    ]))
    .unwrap_err();
    assert!(error.contains("pkgs.verified"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // bad signature (digest updated so signature verification is reached)
    let node = populated_node("bad-signature", "x86_64");
    let mut index_text = fs::read_to_string(&node.stage.join("pkgs.idx")).unwrap();
    let last = index_text.pop().unwrap();
    index_text.push(if last == '0' { '1' } else { '0' });
    fs::write(node.stage.join("pkgs.idx"), index_text).unwrap();
    rewrite_manifest_index_digest(&node.stage);
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(error.contains("signature"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // bad blob hash
    let node = populated_node("bad-blob", "x86_64");
    let blob = fs::read_dir(node.stage.join("pkgs-store"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| fs::read(path).unwrap().starts_with(b"binary blob"))
        .unwrap();
    let mut bytes = fs::read(&blob).unwrap();
    bytes[0] ^= 0xff;
    fs::write(&blob, bytes).unwrap();
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(error.contains("BLAKE3"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // wrong arch
    let node = populated_node("wrong-arch", "x86_64");
    let manifest = fs::read_to_string(node.stage.join("pkgs.verified"))
        .unwrap()
        .replace("arch=amd64", "arch=arm64");
    fs::write(node.stage.join("pkgs.verified"), manifest).unwrap();
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(error.contains("arch"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // missing blob
    let node = populated_node("missing-blob", "x86_64");
    let blob = fs::read_dir(node.stage.join("pkgs-store"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .next()
        .unwrap();
    fs::remove_file(&blob).unwrap();
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(error.contains("missing package blob"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // unreachable / partial stage
    let node = populated_node("partial-stage", "x86_64");
    fs::remove_file(node.stage.join("hardware.nix")).unwrap();
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(error.contains("hardware.nix"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // non-canonical source tree archive with a matching digest and a valid
    // signature is rejected by SourceTree::parse.
    let node = populated_node("bad-source-tree-signed", "x86_64");
    let source_blob = fs::read_dir(node.stage.join("pkgs-store"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| fs::read(path).unwrap().starts_with(b"R9TREE01\n"))
        .unwrap();
    let old_score = source_blob.file_name().unwrap().to_string_lossy().into_owned();
    let bad_bytes = b"R9TREE01\nnot-a-canonical-entry\n".to_vec();
    let new_score = blake3_hex(&bad_bytes);
    fs::write(node.stage.join("pkgs-store").join(&new_score), &bad_bytes).unwrap();
    fs::remove_file(&source_blob).unwrap();
    let index_text = fs::read_to_string(node.stage.join("pkgs.idx")).unwrap();
    let mut records = Vec::new();
    for line in index_text.lines() {
        if let Some(rest) = line.strip_prefix("pkg\t") {
            let fields: Vec<&str> = rest.split('\t').collect();
            let score_hex = if fields[2] == old_score { new_score.clone() } else { fields[2].to_owned() };
            let mut score = [0u8; 32];
            for (i, byte) in score.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&score_hex[2 * i..2 * i + 2], 16).unwrap();
            }
            let tree_root = if fields[5] == old_score { new_score.clone() } else { fields[5].to_owned() };
            let bins = if fields[4].is_empty() {
                Vec::new()
            } else {
                fields[4].split(',').map(str::to_owned).collect()
            };
            records.push(PkgRecord::new(
                fields[0], fields[1], PkgArch::Amd64, score, fields[3], bins, tree_root,
            ));
        }
    }
    let index = PkgIndex::new(PkgArch::Amd64, 1_700_000_000, records)
        .unwrap()
        .signed(&PKG_SEED)
        .unwrap();
    let index_bytes = index.encode().unwrap().into_bytes();
    fs::write(node.stage.join("pkgs.idx"), &index_bytes).unwrap();
    let evaluated =
        evaluate_node_config(&StdFsLoader, node.fixture.config.to_str().unwrap(), "x86_64").unwrap();
    let resolved = resolve_generation_packages(&evaluated.spec, &index).unwrap();
    let mut lines = BTreeMap::new();
    for pkg in resolved.all_packages() {
        let tree_root = if pkg.layer == "source" {
            pkg.tree_root.clone()
        } else if pkg.tree_root.is_empty() {
            "-".to_owned()
        } else {
            pkg.tree_root.clone()
        };
        lines.insert(
            format!(
                "package={}\t{}\t{}\t{}\t{}",
                pkg.layer,
                pkg.name,
                pkg.version,
                pkg.score_hex(),
                tree_root
            ),
            (),
        );
    }
    let mut fixed = format!(
        "# r9-install pkgs.verified v1\narch=amd64\nindex_blake3={}\nindex_pubkey={}\n",
        blake3_hex(&index_bytes),
        pkg_pubkey_hex()
    );
    for line in lines.keys() {
        fixed.push_str(line);
        fixed.push('\n');
    }
    fs::write(node.stage.join("pkgs.verified"), fixed).unwrap();
    let error = run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap_err();
    assert!(
        error.contains("R9TREE01") || error.contains("source tree") || error.contains("canonical"),
        "{error}"
    );
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);

    // missing --yes is refused before any write
    let node = populated_node("no-yes", "x86_64");
    let mut req = request(&node);
    req.yes = false;
    let error = run_factory_reset_with(&mut HostStorage::new(), &req).unwrap_err();
    assert!(error.contains("--yes"), "{error}");
    assert_old_intact(&node);
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn populated_node_factory_reset_erases_and_seeds_clean_root_with_real_disk_format() {
    let node = populated_node("full-reset", "x86_64");
    old_vault_still_opens(&node.nvram);
    assert!(!factory_recovery_required(&node.root));
    let old_layout = plan_disk_layout(DISK_SIZE, false, true);
    let fossil_part = old_layout.partition("fossil").unwrap().clone();
    let nvram_part = old_layout.partition("r9nvram").unwrap().clone();

    let argv = args(&[
        "factory-reset",
        "--stage-dir",
        node.stage.to_str().unwrap(),
        "--config",
        node.fixture.config.to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
        "--disk",
        node.disk.to_str().unwrap(),
        "--nvram",
        node.nvram.to_str().unwrap(),
        "--pkg-pubkey",
        &pkg_pubkey_hex(),
        "--yes",
        "--no-reboot",
    ]);
    let lines = run_cli(&argv).unwrap();
    assert!(lines.iter().any(|line| line.contains("factory-reset validated")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("factory-reset seeded")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("reboot=deferred")), "{lines:?}");

    // New config/hardware and package closure are seeded byte-exact.
    assert_eq!(fs::read(node.root.join("cfg/r9/configuration.nix")).unwrap(), node.fixture.config_text.as_bytes());
    assert_eq!(fs::read(node.root.join("cfg/r9/hardware.nix")).unwrap(), node.fixture.hardware_text.as_bytes());
    assert_eq!(fs::read(node.root.join("cfg/r9/pkgs.idx")).unwrap(), fs::read(&node.fixture.index).unwrap());
    assert_eq!(fs::read(node.root.join("cfg/r9/pkgs.verified")).unwrap(), node.fixture.expected_manifest.as_bytes());
    for entry in fs::read_dir(node.stage.join("pkgs-store")).unwrap().flatten() {
        let name = entry.file_name();
        assert!(node.root.join("cfg/r9/pkgs-store").join(&name).is_file());
    }
    assert!(!node.root.join("cfg/r9/current").exists());
    assert!(!node.root.join("cfg/r9/install-complete").exists());
    assert!(!node.root.join("cfg/r9/generations/gen-0001").exists());
    assert!(!node.root.join("cfg/r9/generations/gen-0002").exists());
    assert!(!fs::read_to_string(node.root.join("cfg/r9/configuration.nix")).unwrap().contains("old configuration"));
    let state = read_reset_state(&node.root).expect("seeded reset state");
    assert_eq!(state.phase, ResetPhase::Seeded);
    assert!(factory_reset_pending(&GenerationRoot::new(&node.root)));
    assert!(factory_recovery_required(&node.root));

    // Old credentials, users, vaults, PSKs, tickets, data, temp and service
    // state are gone.
    for rel in [
        "adm/users",
        "adm/mesh/glenda.r9/ca.key",
        "adm/mesh/glenda.r9/dom.psk",
        "adm/mesh/glenda.r9/server.x25519",
        "adm/mesh/glenda.r9/revoked.roar",
        "usr/glenda/private.txt",
        "n/dom/old.r9/peers/client.cert",
        "cfg/r9/wifi.secret",
        "cfg/r9/root-kid1.recovery",
        "srv/old-service",
        "tmp/old.tmp",
    ] {
        assert!(!node.root.join(rel).exists(), "{rel} must be erased");
    }
    // Preserved installer boot assets / gen-0000 environment survive.
    assert_eq!(
        fs::read(node.root.join("n/9fat/plan9.ini")).unwrap(),
        b"[menu]\nmenudefault=gen0000,3\n"
    );
    assert_eq!(
        fs::read(node.root.join("cfg/r9/installer/gen-0000/info")).unwrap(),
        b"installer generation"
    );
    assert!(node.root.join("cfg/r9/generations/gen-0000/service.manifest").is_file());
    assert!(node.root.join("lib/install-base/rc/bin/r9-bootstrap").is_file());
    assert!(node.root.join("rc/bin/r9-bootstrap").is_file());
    assert_eq!(
        fs::read(node.root.join("rc/bin/termrc")).unwrap(),
        b"#!/bin/rc\nexec rc -i\n"
    );

    // Complete NVRAM region is zero; old passphrase cannot unseal anything.
    let nvram = fs::read(&node.nvram).unwrap();
    assert_eq!(nvram.len() as u64, NVRAM_REGION_LEN);
    assert!(nvram.iter().all(|byte| *byte == 0), "NVRAM must be fully zeroed");
    let mut store = FileBlockStore::open(node.nvram.to_str().unwrap()).unwrap();
    let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    assert!(read_latest_vault_record_with_params(&mut store, VaultKind::PrimaryNodeKeys, OLD_SECRET, &params).is_err());
    assert!(read_latest_vault_record_with_params(&mut store, VaultKind::OperatorAuthorityKeys, OLD_OPERATOR_SECRET, &params).is_err());

    // New genesis with a new passphrase starts at tx_seq 1; the old
    // passphrase still fails against the new vault.
    let root_config = node.root.join("cfg/r9/configuration.nix");
    let evaluated = evaluate_node_config(
        &StdFsLoader,
        root_config.to_str().unwrap(),
        "x86_64",
    )
    .unwrap();
    let staged = write_staged_authority(&node.root, "glenda.r9");
    let mut entropy = DeterministicEntropy::from_label(b"factory-new-genesis");
    let inputs = GenesisInputs {
        primary: PrimarySecret::Passphrase(NEW_SECRET.to_vec()),
        operator: None,
        recovery: None,
        node_x25519_seed: Some([0x44; 32]),
        beacon_seed: Some([0x55; 32]),
        sas: None,
    };
    struct NoClaim;
    impl EnrollClaim for NoClaim {
        fn claim(&mut self, _endpoint: &str, _request: &[u8; 80]) -> Result<Vec<u8>, String> {
            Err("no claim".to_owned())
        }
    }
    let mut claim = NoClaim;
    let report = run_genesis(
        &evaluated.spec,
        root_config.to_str().unwrap(),
        &GenesisPaths::for_root(&node.root),
        &inputs,
        &mut entropy,
        &params,
        &KdfParams::reduced_for_tests(UnlockPolicy::DualOperator),
        &mut claim,
    )
    .unwrap();
    assert_eq!(report.scenario, "1B");
    assert_eq!(report.primary_seq, 1);
    assert_eq!(report.root_ca_pub, encode_hex(&staged.ca_pub));
    let mut store = FileBlockStore::open(node.nvram.to_str().unwrap()).unwrap();
    let (seq, plain) = read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        NEW_SECRET,
        &params,
    )
    .unwrap();
    assert_eq!(seq, 1);
    let text = String::from_utf8_lossy(&plain);
    assert!(text.contains(&format!("key proto=mesh_ca dom=glenda.r9 kid=1 epoch=1 pub={} issuer={}", encode_hex(&staged.ca_pub), encode_hex(&staged.issuer_id))), "{text}");
    assert!(text.contains("key proto=mesh_peer"));
    assert!(text.contains(&format!("cred={}", staged.cred_hex)), "{text}");
    assert!(!text.contains(" cert="), "legacy certificate ctl line rejected");
    assert!(read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        OLD_SECRET,
        &params,
    )
    .is_err());
    assert_eq!(slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::A).unwrap(), Some(1));

    // Real partition table + Fossil/Venti format on the disk: sector-1
    // Plan 9 table parses to the planner layout, 9fat bytes are preserved,
    // and the fossil partition carries a real R9VENTI1 header.
    let disk_bytes = fs::read(&node.disk).unwrap();
    let table = parse_plan9_table(&disk_bytes[512..1024]).unwrap();
    assert_eq!(table, old_layout.partitions);
    let names: Vec<&str> = table.iter().map(|part| part.name.as_str()).collect();
    assert_eq!(names, ["9fat", "r9nvram", "fossil"]);
    assert_eq!(&disk_bytes[1024 * 1024..1024 * 1024 + node.old_9fat_marker.len()], &node.old_9fat_marker[..]);
    assert_eq!(
        &disk_bytes[fossil_part.start_byte as usize..fossil_part.start_byte as usize + 8],
        b"R9VENTI1"
    );
    let old_marker_at = (fossil_part.start_byte + 10 * 1024 * 1024) as usize;
    assert!(
        disk_bytes[old_marker_at..old_marker_at + node.old_fossil_marker.len()]
            .iter()
            .all(|byte| *byte == 0),
        "old fossil data marker must be wiped"
    );
    let nvram_start = nvram_part.start_byte as usize;
    assert!(
        disk_bytes[nvram_start..nvram_start + 4096].iter().all(|byte| *byte == 0),
        "disk r9nvram region must be zeroed before formatting"
    );
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn factory_reset_runs_for_arm64_and_seeds_arm64_layout() {
    let node = populated_node("arm64-reset", "aarch64");
    let mut req = request(&node);
    req.arch = "aarch64".to_owned();
    // Config/pubkey manifest arch is arm64; request needs matching arch.
    let report = run_factory_reset_with(&mut HostStorage::new(), &req).unwrap();
    assert!(report.seeded);
    assert!(report.partitions.iter().any(|name| name == "fossil"));
    assert!(node.root.join("arm64/bin").is_dir());
    assert!(!node.root.join("cfg/r9/current").exists());
    let disk = fs::read(&node.disk).unwrap();
    assert_eq!(parse_plan9_table(&disk[512..1024]).unwrap()[0].name, "9fat");
    let layout = plan_disk_layout(DISK_SIZE, false, true);
    let fossil = layout.partition("fossil").unwrap();
    assert_eq!(
        &disk[fossil.start_byte as usize..fossil.start_byte as usize + 8],
        b"R9VENTI1"
    );
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn rv2_same_sd_apply_preserves_every_manifest_extent_and_writes_gpt() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let dir = temp_dir("rv2-manifest");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let stage = dir.join("stage");
    let nvram = dir.join("r9nvram");
    nvram_file(&nvram);
    let fixture = build_stage(&stage, "riscv64", &nvram, false);
    let disk = dir.join("disk.img");
    let disk_size = 600 * 1024 * 1024u64;
    let file = fs::OpenOptions::new().create(true).read(true).write(true).open(&disk).unwrap();
    file.set_len(disk_size).unwrap();
    drop(file);
    let extents = BoardExtents::orangepi_rv2().unwrap();
    let layout = plan_disk_layout_with_extents(disk_size, false, true, &extents).unwrap();
    assert_eq!(layout.partition("9fat").unwrap().start_byte, 0x400000);
    assert_eq!(layout.partition("r9nvram").unwrap().start_byte, 0xc400000);
    assert_eq!(layout.partition("fossil").unwrap().start_byte % 8192, 0);

    let mut expected = BTreeMap::new();
    let mut file = fs::OpenOptions::new().read(true).write(true).open(&disk).unwrap();
    for region in extents.preserved() {
        let bytes: Vec<u8> = (0..region.length)
            .map(|offset| ((offset as u64).wrapping_mul(31) ^ region.start ^ 0x5a) as u8)
            .map(|byte: u8| if byte == 0 { 0xa5 } else { byte })
            .collect();
        file.seek(SeekFrom::Start(region.start)).unwrap();
        file.write_all(&bytes).unwrap();
        expected.insert(region.name.clone(), bytes);
    }
    let nvram_part = extents.region("r9nvram").unwrap();
    file.seek(SeekFrom::Start(nvram_part.start)).unwrap();
    file.write_all(&[0x5a; 4096]).unwrap();
    drop(file);

    let req = FactoryResetRequest {
        stage_dir: stage.clone(),
        config: Some(fixture.config.clone()),
        root: root.clone(),
        disk: Some(disk.to_string_lossy().into_owned()),
        nvram: Some(nvram.to_string_lossy().into_owned()),
        pkg_pubkey: Some(pkg_pubkey_hex()),
        arch: "riscv64".to_owned(),
        yes: true,
        reboot: false,
    };
    let report = run_factory_reset_with(&mut HostStorage::new(), &req).unwrap();
    assert!(report.seeded);
    assert!(report.partitions.iter().any(|name| name == "9fat"));
    assert!(report.partitions.iter().any(|name| name == "r9nvram"));
    assert!(report.partitions.iter().any(|name| name == "fossil"));

    let disk_bytes = fs::read(&disk).unwrap();
    for region in extents.preserved() {
        let start = region.start as usize;
        let end = start + region.length as usize;
        assert_eq!(
            &disk_bytes[start..end],
            expected[&region.name].as_slice(),
            "preserved extent '{}' changed during same-SD apply",
            region.name
        );
    }
    let nvram_start = nvram_part.start as usize;
    assert!(
        disk_bytes[nvram_start..nvram_start + 4096].iter().all(|byte| *byte == 0),
        "mutable r9nvram range must be wiped"
    );
    assert_eq!(&disk_bytes[512..520], b"EFI PART");
    assert_eq!(disk_bytes[446 + 4], 0xee, "protective MBR entry");
    let names: Vec<String> =
        gpt_entries(&layout, &extents).unwrap().into_iter().map(|entry| entry.name).collect();
    for want in ["fsbl", "opensbi", "uboot", "bootfs", "gen-0000", "r9nvram", "fossil"] {
        assert!(names.iter().any(|name| name == want), "GPT lacks {want}: {names:?}");
    }
    let fossil = layout.partition("fossil").unwrap();
    assert_eq!(
        &disk_bytes[fossil.start_byte as usize..fossil.start_byte as usize + 8],
        b"R9VENTI1"
    );

    let mut bad = layout.clone();
    bad.partitions.iter_mut().find(|part| part.name == "9fat").unwrap().start_byte = 8192;
    assert!(validate_layout_with_extents(&bad, &extents).is_err());
    let too_small = extents.data_start().unwrap() + 4096;
    assert!(plan_disk_layout_with_extents(too_small, false, true, &extents).is_err());
    let mut truncated = fs::File::open(&disk).unwrap();
    let mut header = [0u8; 16];
    truncated.seek(SeekFrom::Start(512)).unwrap();
    truncated.read_exact(&mut header).unwrap();
    assert_eq!(&header[..8], b"EFI PART");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn power_loss_at_each_destructive_stage_never_promotes_or_resurrects_old_node() {
    for stage in [
        ResetStage::PendingMarked,
        ResetStage::NvramErased,
        ResetStage::DiskWiped,
        ResetStage::PartitionTableWritten,
        ResetStage::FilesystemsFormatted,
        ResetStage::RootWiped,
        ResetStage::RootSeeded,
        ResetStage::RebootRequested,
    ] {
        let node = populated_node(&format!("fault-{}", stage.label()), "x86_64");
        let mut req = request(&node);
        req.reboot = true;
        let mut fault = FaultStorage::failing_at(HostStorage::new(), stage);
        let error = run_factory_reset_with(&mut fault, &req).unwrap_err();
        assert!(error.contains("injected power loss"), "{stage:?}: {error}");
        assert!(factory_recovery_required(&node.root), "{stage:?}: gen-0000 recovery required");
        assert!(read_reset_state(&node.root).is_some_and(|state| state.phase != ResetPhase::Activated));
        assert!(!node.root.join("cfg/r9/install-complete").exists(), "{stage:?}: no promoted marker");
        if matches!(
            stage,
            ResetStage::RootWiped | ResetStage::RootSeeded | ResetStage::RebootRequested
        ) {
            assert!(!node.root.join("cfg/r9/generations/gen-0001").exists(), "{stage:?}: old generation gone");
            assert!(!node.root.join("cfg/r9/current").exists(), "{stage:?}: no current pointer");
        }
        if !matches!(stage, ResetStage::PendingMarked) {
            // Every post-erase stage has destroyed or begun destroying the
            // old NVRAM; old passphrase cannot unseal anything.
            let bytes = fs::read(&node.nvram).unwrap();
            assert!(bytes.iter().all(|byte| *byte == 0), "{stage:?}: NVRAM zeroed");
            let mut store = FileBlockStore::open(node.nvram.to_str().unwrap()).unwrap();
            let params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
            assert!(read_latest_vault_record_with_params(
                &mut store,
                VaultKind::PrimaryNodeKeys,
                OLD_SECRET,
                &params,
            )
            .is_err());
        }
        let _ = fs::remove_dir_all(&node.dir);
    }
}

#[test]
fn reboot_marker_is_requested_when_reboot_is_enabled() {
    let node = populated_node("reboot-request", "x86_64");
    let marker = node.dir.join("reboot.marker");
    let mut req = request(&node);
    req.reboot = true;
    let mut storage = HostStorage::with_reboot_marker(&marker);
    let report = run_factory_reset_with(&mut storage, &req).unwrap();
    assert!(report.reboot_requested);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "reboot\n");
    assert!(report_lines(&report).iter().any(|line| line.contains("reboot=requested")));
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn activation_failure_leaves_gen_0000_recovery_and_success_promotes_last() {
    let node = populated_node("activation", "x86_64");
    run_factory_reset_with(&mut HostStorage::new(), &request(&node)).unwrap();
    let gens = GenerationRoot::new(&node.root);
    // Live-root install creates gen-0001 from the seeded configuration and
    // package store (host mode does not run genesis).
    let install = run_cli(&args(&[
        "install",
        "--config",
        node.root.join("cfg/r9/configuration.nix").to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
        "--yes",
    ]))
    .unwrap();
    assert!(install[0].starts_with("Installed gen-0001"), "{install:?}");
    assert_eq!(gens.read_current(), Some(1));
    let manifest = gens.read_manifest(1).unwrap();

    // Failed activation: health check rejects an incomplete unit set; no
    // promotion happens and record_failure clears current/install-complete.
    let bad_status = StatusReport {
        current: Some("gen-0001".to_owned()),
        desired: Some("gen-0001".to_owned()),
        previous: None,
        active_units: vec![],
        pending: None,
        session_pending: None,
    };
    let error = promote_factory_reset_after_activation(&gens, "gen-0001", &bad_status).unwrap_err();
    assert!(error.contains("active units"), "{error}");
    assert!(!node.root.join("cfg/r9/install-complete").exists());
    assert_eq!(read_reset_state(&node.root).unwrap().phase, ResetPhase::Seeded);
    assert!(factory_recovery_required(&node.root));
    record_factory_reset_activation_failure(&gens, "gen-0001", "unit failed").unwrap();
    assert!(gens.read_current().is_none(), "half-promoted current must be cleared");
    assert!(!node.root.join("cfg/r9/install-complete").exists());
    let state = read_reset_state(&node.root).unwrap();
    assert_eq!(state.phase, ResetPhase::Seeded);
    assert!(state.last_error.as_deref().unwrap().contains("unit failed"));
    assert!(factory_recovery_required(&node.root));

    // Retry activation with a healthy status promotes: menu default first,
    // then the validated install-complete marker.
    gens.write_current(1).unwrap();
    let healthy = StatusReport {
        current: Some("gen-0001".to_owned()),
        desired: Some("gen-0001".to_owned()),
        previous: None,
        active_units: manifest.units.iter().map(|unit| unit.id.clone()).collect(),
        pending: None,
        session_pending: None,
    };
    let promoted = promote_factory_reset_after_activation(&gens, "gen-0001", &healthy).unwrap();
    assert!(promoted.promoted);
    assert_eq!(promoted.digest, manifest.digest);
    let complete = read_install_complete(&node.root).expect("install-complete marker");
    assert_eq!(complete.gen_id, "gen-0001");
    assert_eq!(complete.digest, manifest.digest);
    let ini = fs::read_to_string(node.root.join("n/9fat/plan9.ini")).unwrap();
    assert!(ini.contains("menudefault=gen0001"), "{ini}");
    let state = read_reset_state(&node.root).unwrap();
    assert_eq!(state.phase, ResetPhase::Activated);
    assert!(!factory_recovery_required(&node.root));
    assert!(!factory_reset_pending(&gens));
    // Subsequent normal boots do not re-promote.
    let again = promote_factory_reset_after_activation(&gens, "gen-0001", &healthy).unwrap();
    assert!(!again.promoted);
    // Old credentials are still absent after activation.
    assert!(!node.root.join("adm/mesh/glenda.r9/ca.key").exists());
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn normal_install_switch_and_rollback_are_unchanged_and_do_not_reset() {
    let node = populated_node("normal-regression", "x86_64");
    // Seed the normal root with the package store so additive install works.
    write_root_file(&node.root, "cfg/r9/configuration.nix", node.fixture.config_text.as_bytes());
    write_root_file(&node.root, "cfg/r9/hardware.nix", node.fixture.hardware_text.as_bytes());
    write_root_file(&node.root, "cfg/r9/pkgs.idx", &fs::read(&node.fixture.index).unwrap());
    fs::create_dir_all(node.root.join("cfg/r9/pkgs-store")).unwrap();
    for entry in fs::read_dir(node.stage.join("pkgs-store")).unwrap().flatten() {
        fs::copy(entry.path(), node.root.join("cfg/r9/pkgs-store").join(entry.file_name())).unwrap();
    }
    let config = node.root.join("cfg/r9/configuration.nix");
    let install = run_cli(&args(&[
        "install",
        "--config",
        config.to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
        "--yes",
    ]))
    .unwrap();
    assert!(install[0].starts_with("Installed gen-0003"), "{install:?}");
    assert!(node.root.join("adm/users").is_file(), "normal install is additive");
    assert!(node.root.join("usr/glenda/private.txt").is_file());
    assert_eq!(fs::read(&node.nvram).unwrap(), node.old_nvram);
    assert!(!node.root.join(RESET_STATE_REL).exists());
    let marker = read_install_complete(&node.root).expect("install-complete refreshed to gen-0003");
    assert_eq!(marker.gen_id, "gen-0003");
    let gen3_digest = fs::read_to_string(node.root.join("cfg/r9/generations/gen-0003/digest.blake3"))
        .unwrap_or_default();
    if !gen3_digest.trim().is_empty() {
        assert_eq!(marker.digest, gen3_digest.trim());
    }
    let install_menu = fs::read_to_string(node.root.join("n/9fat/plan9.ini")).unwrap();
    assert!(install_menu.contains("menudefault=gen0003"), "{install_menu}");

    // switch builds gen-0004 and moves current.
    let switched = run_cli(&args(&[
        "switch",
        "--config",
        config.to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
    ]))
    .unwrap();
    assert!(switched[0].starts_with("OK gen=gen-0004"), "{switched:?}");
    assert_eq!(GenerationRoot::new(&node.root).read_current(), Some(4));
    assert_eq!(read_install_complete(&node.root).unwrap().gen_id, "gen-0004");
    assert!(node.root.join("usr/glenda/private.txt").is_file());
    assert_eq!(fs::read(&node.nvram).unwrap(), node.old_nvram);

    // rollback returns to the additive installed generation without
    // touching state or NVRAM.
    let rolled = run_cli(&args(&[
        "rollback",
        "--root",
        node.root.to_str().unwrap(),
        "--to",
        "gen-0003",
    ]))
    .unwrap();
    assert!(rolled[0].starts_with("Rolled back to gen-0003"), "{rolled:?}");
    assert_eq!(GenerationRoot::new(&node.root).read_current(), Some(3));
    assert_eq!(read_install_complete(&node.root).unwrap().gen_id, "gen-0003");
    let rollback_menu = fs::read_to_string(node.root.join("n/9fat/plan9.ini")).unwrap();
    assert!(rollback_menu.contains("menudefault=gen0003"), "{rollback_menu}");
    assert!(node.root.join("adm/users").is_file());
    assert_eq!(fs::read(&node.nvram).unwrap(), node.old_nvram);
    assert!(!node.root.join(RESET_STATE_REL).exists());
    let _ = fs::remove_dir_all(&node.dir);
}

#[test]
fn nvram_pure_erasure_zeroes_all_slots_trailing_bytes_and_restarts_sequence_at_one() {
    let mut store = MemoryBlockStore::new(NVRAM_REGION_LEN as usize);
    let pass_params = KdfParams::reduced_for_tests(UnlockPolicy::Passphrase);
    let mut entropy = DeterministicEntropy::from_label(b"mem-old-primary");
    for _ in 0..2 {
        commit_vault_record(
            &mut store,
            VaultKind::PrimaryNodeKeys,
            UnlockPolicy::Passphrase,
            OLD_SECRET,
            b"key proto=mesh_peer dom=old.r9 !psk=deadbeef\n",
            &mut entropy,
            &pass_params,
        )
        .unwrap();
    }
    let mut op_entropy = DeterministicEntropy::from_label(b"mem-old-operator");
    commit_vault_record(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        UnlockPolicy::Passphrase,
        OLD_OPERATOR_SECRET,
        b"key proto=mesh_ca dom=old.r9 kid=2 !signpriv=cc\n",
        &mut op_entropy,
        &pass_params,
    )
    .unwrap();
    // Populate trailing region ciphertext.
    store.write_at(NVRAM_REGION_LEN - 128, b"trailing old ciphertext bytes").unwrap();
    assert!(store.data().iter().any(|byte| *byte != 0));
    erase_nvram(&mut store).unwrap();
    assert!(store.data().iter().all(|byte| *byte == 0), "entire 4 MiB must be zero");
    assert!(read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        OLD_SECRET,
        &pass_params,
    )
    .is_err());
    assert!(read_latest_vault_record_with_params(
        &mut store,
        VaultKind::OperatorAuthorityKeys,
        OLD_OPERATOR_SECRET,
        &pass_params,
    )
    .is_err());
    let mut new_entropy = DeterministicEntropy::from_label(b"mem-new-primary");
    let seq = commit_vault_record(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        UnlockPolicy::Passphrase,
        NEW_SECRET,
        b"key proto=mesh_peer dom=new.r9 !psk=cafebabe\n",
        &mut new_entropy,
        &pass_params,
    )
    .unwrap();
    assert_eq!(seq, 1, "new commits start at sequence 1 after erase");
    assert_eq!(slot_sequence(&mut store, VaultKind::PrimaryNodeKeys, VaultSlot::A).unwrap(), Some(1));
    let (seq, plain) =
        read_latest_vault_record_with_params(&mut store, VaultKind::PrimaryNodeKeys, NEW_SECRET, &pass_params)
            .unwrap();
    assert_eq!(seq, 1);
    assert!(String::from_utf8_lossy(&plain).contains("new.r9"));
    assert!(read_latest_vault_record_with_params(
        &mut store,
        VaultKind::PrimaryNodeKeys,
        OLD_SECRET,
        &pass_params,
    )
    .is_err());
}

#[test]
fn real_partition_table_and_fossil_venti_formatters_write_expected_on_disk_magic() {
    let layout = DiskLayout {
        total_bytes: 48 * 1024 * 1024,
        sector_size: 512,
        partitions: vec![
            PlannedPartition { name: "9fat".to_owned(), start_byte: 8192, size_bytes: 1024 * 1024 },
            PlannedPartition { name: "r9nvram".to_owned(), start_byte: 8192 + 1024 * 1024, size_bytes: 4 * 1024 * 1024 },
            PlannedPartition { name: "arenas0".to_owned(), start_byte: 8192 + 5 * 1024 * 1024, size_bytes: 16 * 1024 * 1024 },
            PlannedPartition { name: "isect0".to_owned(), start_byte: 8192 + 21 * 1024 * 1024, size_bytes: 8 * 1024 * 1024 },
            PlannedPartition { name: "fossil".to_owned(), start_byte: 8192 + 29 * 1024 * 1024, size_bytes: 16 * 1024 * 1024 },
        ],
    };
    let table = encode_plan9_table(&layout).unwrap();
    assert_eq!(&table[..5], b"part ");
    assert_eq!(parse_plan9_table(&table).unwrap(), layout.partitions);
    let mut storage = MemStorage::new();
    storage.add_device("disk", vec![0u8; layout.total_bytes as usize]);
    format_layout(&mut storage, "disk", &layout).unwrap();
    let bytes = storage.device("disk").unwrap();
    let arenas = layout.partition("arenas0").unwrap();
    assert_eq!(&bytes[arenas.start_byte as usize..arenas.start_byte as usize + 8], b"R9VENTI1");
    let isect = layout.partition("isect0").unwrap();
    assert_eq!(&bytes[isect.start_byte as usize..isect.start_byte as usize + 8], b"R9VIDX01");
    let fossil = layout.partition("fossil").unwrap();
    assert_eq!(&bytes[fossil.start_byte as usize..fossil.start_byte as usize + 8], b"R9VENTI1");
    // The 200 MiB planner used by CLI tests has the expected partitions.
    let planned = plan_disk_layout(DISK_SIZE, false, true);
    assert_eq!(
        planned.partitions.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["9fat", "r9nvram", "fossil"]
    );
}

#[test]
fn package_index_trust_uses_flag_config_key_then_root_ca_fallback() {
    let dir = temp_dir("trust-key");
    let fixture = build_stage(&dir, "x86_64", Path::new("/tmp/nvram"), false);
    // No explicit flag: config's mesh.authority.rootCaPub is the package key.
    let verified = verify_stage(&dir, Some(&fixture.config), "x86_64", None).unwrap();
    assert_eq!(encode_hex(&verified.pkg_pubkey), pkg_pubkey_hex());
    // A different explicit key is refused.
    let wrong = encode_hex(&public_key_from_seed(&[0x99; 32]));
    let error = verify_stage(&dir, Some(&fixture.config), "x86_64", Some(&wrong)).unwrap_err();
    assert!(error.contains("index_pubkey") || error.contains("signature"), "{error}");
    // system.pkgIndexPubkey in the evaluated config is preferred over the
    // rootCaPub fallback.
    let config_path = dir.join("configuration.nix");
    let text = fs::read_to_string(&config_path).unwrap();
    let text = text.replace(
        &format!("rootCaPub = \"{}\"", pkg_pubkey_hex()),
        "rootCaPub = \"3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001\"",
    );
    let text = text.replace(
        "  system.stateVersion",
        &format!(
            "  system.pkgIndexPubkey = \"{}\";\n  system.stateVersion",
            pkg_pubkey_hex()
        ),
    );
    fs::write(&config_path, text).unwrap();
    let verified = verify_stage(&dir, Some(&config_path), "x86_64", None).unwrap();
    assert_eq!(encode_hex(&verified.pkg_pubkey), pkg_pubkey_hex());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn boot_activation_plan_uses_selected_generation_nvram_and_unlock_policy() {
    let dir = temp_dir("boot-plan");
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let stage = dir.join("stage");
    fs::create_dir_all(&stage).unwrap();
    let gen_nvram = dir.join("gen-r9nvram");
    fs::write(stage.join("hardware.nix"), hardware_text("x86_64", &gen_nvram, "passphrase")).unwrap();
    fs::write(stage.join("configuration.nix"), config_text(&pkg_pubkey_hex(), false)).unwrap();
    let config = stage.join("configuration.nix");
    let evaluated =
        evaluate_node_config(&StdFsLoader, config.to_str().unwrap(), "x86_64").unwrap();
    let gens = GenerationRoot::new(&root);
    gens.write_generation(&evaluated, false, 10).unwrap();
    // Root-level configuration differs; the selected generation's frozen
    // evaluated.nix and manifest must win.
    write_root_file(
        &root,
        "cfg/r9/configuration.nix",
        format!(
            "{{ ... }}: {{ networking = {{ sysname = \"other\"; domain = \"other.r9\"; }}; \
             mesh.authority = {{ enable = true; mode = \"standalone\"; rootCaPub = \"{}\"; }}; \
             boot.nvram.partition = \"/wrong/nvram\"; boot.nvram.unlockPolicy = \"platform-seed\"; \
             system.stateVersion = \"2026.12\"; }}\n",
            pkg_pubkey_hex()
        )
        .as_bytes(),
    );
    let plan = boot_activation_plan(&gens, Some("gen-0001"), None).unwrap();
    assert_eq!(plan.generation, 1);
    assert_eq!(plan.gen_id, "gen-0001");
    assert_eq!(plan.nvram.as_deref(), Some(gen_nvram.to_str().unwrap()));
    assert_eq!(plan.unlock_policy, UnlockPolicy::Passphrase);
    let explicit = boot_activation_plan(&gens, Some("gen-0001"), Some("/explicit/nvram")).unwrap();
    assert_eq!(explicit.nvram.as_deref(), Some("/explicit/nvram"));
    let with_unlock = r9_rebuild::factory::boot_activation_plan_with(
        &gens,
        Some("gen-0001"),
        None,
        Some(UnlockPolicy::DualOperator),
    )
    .unwrap();
    assert_eq!(with_unlock.unlock_policy, UnlockPolicy::DualOperator);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn manifest_payload_parser_is_strict_about_header_fields_and_sorted_lines() {
    let fixture = build_stage(&temp_dir("manifest-parse"), "x86_64", Path::new("/tmp/nvram"), true);
    let text = fs::read_to_string(&fixture.manifest).unwrap();
    let parsed = parse_pkgs_verified(&text).unwrap();
    assert_eq!(parsed.arch, PkgArch::Amd64);
    assert_eq!(parsed.index_blake3, blake3_hex(&fs::read(&fixture.index).unwrap()));
    assert_eq!(parsed.index_pubkey, pkg_pubkey_hex());
    assert!(!parsed.packages.is_empty());
    // Reverse package lines -> rejected as unsorted.
    let lines: Vec<&str> = text.lines().collect();
    let header = lines[..4].to_vec();
    let mut packages = lines[4..].to_vec();
    packages.reverse();
    let mut bad = header.join("\n");
    bad.push('\n');
    for line in packages {
        bad.push_str(line);
        bad.push('\n');
    }
    assert!(parse_pkgs_verified(&bad).is_err());
    let _ = fs::remove_dir_all(fixture.stage.parent().unwrap());
}

#[test]
fn factory_reset_seeds_newly_staged_mesh_state_and_vault_but_not_old_identities() {
    let node = populated_node("seed-mesh", "x86_64");
    write_root_file(&node.stage, "adm/mesh/glenda.r9/ca.key", b"new staged ca secret");
    write_root_file(&node.stage, "adm/mesh/glenda.r9/ca.pub", &"ab".repeat(32).into_bytes());
    write_root_file(&node.stage, "adm/mesh/glenda.r9/dom.psk", b"new staged domain psk");
    write_root_file(&node.stage, "adm/mesh/glenda.r9/revoked.roar", b"new crl");
    write_root_file(&node.stage, "usr/glenda/lib/mesh.vault", b"new sealed vault");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for rel in [
            "adm/mesh/glenda.r9/ca.key",
            "adm/mesh/glenda.r9/dom.psk",
            "usr/glenda/lib/mesh.vault",
        ] {
            fs::set_permissions(node.stage.join(rel), fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    let lines = run_cli(&args(&[
        "factory-reset",
        "--stage-dir",
        node.stage.to_str().unwrap(),
        "--config",
        node.fixture.config.to_str().unwrap(),
        "--root",
        node.root.to_str().unwrap(),
        "--disk",
        node.disk.to_str().unwrap(),
        "--nvram",
        node.nvram.to_str().unwrap(),
        "--pkg-pubkey",
        &pkg_pubkey_hex(),
        "--yes",
        "--no-reboot",
    ]))
    .unwrap();
    assert!(lines.iter().any(|line| line.contains("factory-reset seeded")), "{lines:?}");
    assert_eq!(
        fs::read(node.root.join("adm/mesh/glenda.r9/ca.key")).unwrap(),
        b"new staged ca secret"
    );
    assert_eq!(
        fs::read(node.root.join("adm/mesh/glenda.r9/dom.psk")).unwrap(),
        b"new staged domain psk"
    );
    assert_eq!(
        fs::read(node.root.join("usr/glenda/lib/mesh.vault")).unwrap(),
        b"new sealed vault"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for rel in [
            "adm/mesh/glenda.r9/ca.key",
            "adm/mesh/glenda.r9/dom.psk",
            "usr/glenda/lib/mesh.vault",
        ] {
            let mode = fs::metadata(node.root.join(rel)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{rel}");
        }
    }
    // Old node secrets are not resurrected.
    assert_ne!(
        fs::read_to_string(node.root.join("adm/mesh/glenda.r9/dom.psk")).unwrap(),
        "old domain psk"
    );
    let _ = fs::remove_dir_all(&node.dir);
}
