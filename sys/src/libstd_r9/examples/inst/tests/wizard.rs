use std::fs;
use std::path::PathBuf;

use inst::wizard::{
    GIB, MAX_SAFE_ARGV_LEN, MIB, ProbedDisk, ProbedNic, RoleToggles, SAS_WORDS, TopologyChoice,
    WizardCore, WizardStep, compute_sas_fingerprint, emit_hardware_nix, plan_disk_partitions,
};

fn inventory() -> inst::wizard::HardwareInventory {
    inst::wizard::HardwareInventory {
        arch: "x86_64".to_owned(),
        cpu_cores: 8,
        total_ram_mib: 16384,
        has_venus_gpu: true,
        has_draw: true,
        has_vmm: true,
        has_audio: false,
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 64 * GIB,
            sector_size: 4096,
        }],
        nics: vec![ProbedNic {
            name: "ether0".to_owned(),
            mac: "52:54:00:12:34:56".to_owned(),
            link_up: true,
            wireless: false,
        }],
    }
}

fn temp_stage(label: &str) -> PathBuf {
    let base = if cfg!(unix) && PathBuf::from("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let path = base.join(format!(
        "r9i-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn core(label: &str) -> WizardCore {
    WizardCore::new(inventory(), temp_stage(label))
}

#[test]
fn standalone_preset_synthesizes_a_valid_pair_of_modules() {
    let core = core("standalone");
    assert_eq!(core.sysname, "desk");
    assert_eq!(core.domain, "glenda.r9");
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(core.config_nix_buf.contains("imports = [ ./hardware.nix ];"));
    assert!(core.config_nix_buf.contains("venti = {"));
    assert!(core.config_nix_buf.contains("arenas") || core.config_nix_buf.contains("arenas"));
    assert!(core.hardware_nix_buf.contains("system.arch = \"x86_64\""));
    assert!(core.hardware_nix_buf.contains("boot.disks.devices.\"/dev/nvme0n1\""));
    assert!(core.hardware_nix_buf.contains("\"9fat\" = {"));
    assert!(core.hardware_nix_buf.contains("networking.interfaces"));
    assert_eq!(core.step, WizardStep::Welcome);
    assert_eq!(WizardStep::ALL.len(), 9);
}

#[test]
fn partition_plan_is_aligned_and_leaves_room_for_every_role() {
    let disk = &inventory().disks[0];
    let parts = plan_disk_partitions(disk, true, true);
    let names: Vec<&str> = parts.iter().map(|part| part.name).collect();
    assert_eq!(names, vec!["9fat", "r9nvram", "swap", "isect0", "arenas0", "fossil"]);

    let mut cursor = 0u64;
    for part in &parts {
        assert_eq!(part.start_byte % 8192, 0, "{} start", part.name);
        assert_eq!(part.size_bytes % 8192, 0, "{} size", part.name);
        assert_eq!(part.start_byte, cursor.max(8192), "{} overlap", part.name);
        cursor = part.start_byte + part.size_bytes;
    }
    assert!(cursor <= disk.total_bytes);

    let arenas = parts.iter().find(|part| part.name == "arenas0").unwrap();
    let isect = parts.iter().find(|part| part.name == "isect0").unwrap();
    assert!(isect.size_bytes >= 64 * MIB);
    assert!(isect.size_bytes * 100 >= arenas.size_bytes * 5);

    let venti_only = plan_disk_partitions(disk, true, false);
    assert!(venti_only.iter().any(|part| part.name == "arenas0"));
    assert!(!venti_only.iter().any(|part| part.name == "fossil"));

    let fossil_only = plan_disk_partitions(disk, false, true);
    assert_eq!(fossil_only.last().unwrap().name, "fossil");
}

#[test]
fn every_topology_preset_validates_and_switches_the_trust_model() {
    let mut core = core("topologies");
    core.apply_topology_preset(TopologyChoice::CompanySeedDa);
    assert_eq!(core.sysname, "da01");
    assert_eq!(core.unlock_policy.as_str(), "dual-operator");
    assert!(core.config_nix_buf.contains("mode = \"company-seed\""));
    assert!(core.config_nix_buf.contains("clusterPskRef = \"nvram://acme.r9/cluster-psk\""));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);

    core.apply_topology_preset(TopologyChoice::JoinExistingDomain);
    assert_eq!(core.sysname, "node01");
    assert_eq!(core.unlock_policy.as_str(), "platform-seed");
    assert!(core.config_nix_buf.contains("mesh.join"));
    assert!(core.config_nix_buf.contains("enrollmentMethod = \"interactive-sas\""));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);

    core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
    assert!(core.config_nix_buf.contains("mesh.authority"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn role_toggles_and_diskless_mode_are_reflected_in_nix() {
    let mut core = core("roles");
    core.roles = RoleToggles {
        venti: false,
        fossil: false,
        cpu: true,
        gpu: true,
        desktop: false,
        audio_export: false,
        r9sl: true,
        dmz_web: false,
        dmz_enroll: false,
        dmz_edge: false,
    };
    core.ephemeral_diskless = true;
    core.regenerate_or_patch_nix();
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(core.hardware_nix_buf.contains("boot.nvram.partition = \"ram-ephemeral\""));
    assert!(core.config_nix_buf.contains("r9sl"));
    assert!(core.config_nix_buf.contains("gpu"));

    core.ephemeral_diskless = false;
    core.roles.venti = true;
    core.roles.fossil = true;
    core.regenerate_or_patch_nix();
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(core.config_nix_buf.contains("/dev/nvme0n1/arenas0"));
    assert!(core.config_nix_buf.contains("/dev/nvme0n1/fossil"));
    core.hw.has_venus_gpu = false;
    core.hw.has_draw = false;
    assert!(warnings_contain(&core, "gpu/desktop"));
}

fn warnings_contain(core: &WizardCore, needle: &str) -> bool {
    core.role_warnings().iter().any(|warning| warning.contains(needle))
}

#[test]
fn lossless_edits_survive_later_role_changes() {
    let mut core = core("lossless");
    let edited = core.config_nix_buf.replacen(
        "{ config, lib, ... }:",
        "# operator comment: keep me\n{ config, lib, ... }:",
        1,
    );
    core.on_user_edited_config_nix(edited);
    assert!(core.last_validation.is_ok());
    assert!(core.config_nix_buf.contains("keep me"));

    core.roles.gpu = true;
    core.roles.desktop = false;
    core.regenerate_or_patch_nix();
    assert!(core.config_nix_buf.contains("keep me"), "comment was lost");
    assert!(core.config_nix_buf.contains("services"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn invalid_edits_are_reported_and_block_staging() {
    let mut core = core("invalid");
    core.on_user_edited_config_nix("{ this is not nix".to_owned());
    assert!(core.last_validation.is_err());
    let error = core.write_stage_files().unwrap_err();
    assert!(error.contains("failed to evaluate"), "{error}");
}

#[test]
fn staged_files_round_trip_and_validate_from_disk() {
    let mut core = core("stage");
    core.sysname = "gpu04".to_owned();
    core.domain = "acme.r9".to_owned();
    core.apply_topology_preset(TopologyChoice::JoinExistingDomain);
    core.regenerate_or_patch_nix();
    let in_memory = core.last_validation.clone().unwrap();

    let generation = core.write_stage_files().expect("stage");
    assert_eq!(generation.generation_blake3, in_memory);
    let hardware = core.stage_dir.join("hardware.nix");
    let config = core.stage_dir.join("configuration.nix");
    assert_eq!(fs::read_to_string(&hardware).unwrap(), core.hardware_nix_buf);
    assert_eq!(fs::read_to_string(&config).unwrap(), core.config_nix_buf);

    fs::remove_dir_all(&core.stage_dir).unwrap();
}

#[test]
fn install_argv_obeys_the_exec_argument_ceiling() {
    let mut core = core("argv");
    let argv = core.install_argv("/bin/r9-rebuild").unwrap();
    assert!(argv_lengths(&argv));
    assert_eq!(argv[1], "install");
    assert_eq!(argv[3], core.stage_dir.join("configuration.nix").to_string_lossy());

    core.stage_dir = PathBuf::from(format!("/tmp/{}", "x".repeat(MAX_SAFE_ARGV_LEN)));
    let error = core.install_argv("/bin/r9-rebuild").unwrap_err();
    assert!(error.contains("safe cap"), "{error}");
}

fn argv_lengths(argv: &[String]) -> bool {
    argv.iter().all(|element| element.len() <= MAX_SAFE_ARGV_LEN)
}

#[test]
fn hardware_nix_is_pure_and_rejects_nothing_it_cannot_quote() {
    let disk = &inventory().disks[0];
    let text = emit_hardware_nix(
        &inventory(),
        Some(disk),
        &plan_disk_partitions(disk, true, true),
        false,
    );
    assert!(text.contains("startByte = 8192"));
    assert!(text.contains("boot.loader.partition = \"/dev/nvme0n1/9fat\""));
    assert!(text.contains("mac = \"52:54:00:12:34:56\""));
    assert!(!text.contains("lib.mkDefault"));
}

#[test]
fn sas_pairing_codes_are_short_stable_and_phonetic() {
    let sas = compute_sas_fingerprint("acme.r9", &[1u8; 32], &[2u8; 32], &[3u8; 32]);
    assert_eq!(sas.hex_code.len(), 9);
    assert!(sas.word_code.split('-').all(|word| SAS_WORDS.contains(&word)));
    assert_eq!(sas, compute_sas_fingerprint("acme.r9", &[1u8; 32], &[2u8; 32], &[3u8; 32]));
}

#[test]
fn same_card_boot_reuses_the_card_fossil_root_without_a_disk_plan() {
    let mut core = core("same-card");
    core.same_card_root_device = Some("#S/sdF0/fossil".to_owned());
    core.ephemeral_diskless = true;
    core.regenerate_or_patch_nix();
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(
        core.config_nix_buf.contains("boot.root.method = \"fossil\""),
        "{}",
        core.config_nix_buf
    );
    assert!(
        core.config_nix_buf.contains("boot.root.device = \"#S/sdF0/fossil\""),
        "{}",
        core.config_nix_buf
    );
    assert!(core.hardware_nix_buf.contains("boot.nvram.partition = \"ram-ephemeral\""));
    assert!(core.planned_partitions().is_empty());
    core.confirm_destructive_reset(true, "ERASE").unwrap();
    let argv = core.factory_reset_argv_for_target("/bin/r9-rebuild", "/", None).unwrap();
    assert!(!argv.contains(&"--disk".to_owned()), "{argv:?}");
}
