use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::schema::{Arch, UnlockPolicy};
use r9_nixcfg::{MemoryLoader, evaluate_node_config};
use r9_rebuild::generation::{
    BootEntry, GenerationError, GenerationRoot, INSTALLER_GEN_ID, INSTALLER_GEN_NUM,
    INSTALLER_MENU_LABEL, InstallCompleteMarker, canonical_plan9_key, format_install_complete_marker,
    normalize_plan9_ini, parse_install_complete_marker, parse_plan9_ini_keys,
    synthesize_plan9_ini,
};

const ROOT_CA: &str = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";

fn temp_root(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-rebuild-installer-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(path.join("n/9fat")).unwrap();
    fs::create_dir_all(path.join("cfg/r9/generations")).unwrap();
    path
}

fn evaluate(sysname: &str, unlock: &str, nvram: &str) -> r9_nixcfg::EvaluatedGeneration {
    let mut loader = MemoryLoader::new();
    loader.insert(
        "/cfg/r9/configuration.nix",
        format!(
            r#"
            {{ ... }}:
            {{
              networking = {{ sysname = "{sysname}"; domain = "glenda.r9"; }};
              mesh.authority = {{
                enable = true;
                mode = "standalone";
                rootCaPub = "{ROOT_CA}";
              }};
              boot.nvram = {{ partition = "{nvram}"; unlockPolicy = "{unlock}"; }};
              services.cpu.enable = false;
              system.stateVersion = "2026.12";
            }}
            "#
        ),
    );
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64").expect("valid config")
}

fn write_installer_generation(root: &Path, arch: Arch) {
    let dir = root.join(format!("cfg/r9/generations/{INSTALLER_GEN_ID}"));
    fs::create_dir_all(dir.join("svc")).unwrap();
    fs::write(dir.join("installer.manifest"), "R9INSTALLER01\nmode=full\n").unwrap();
    let digest = "0".repeat(64);
    fs::write(
        dir.join("service.manifest"),
        format!(
            "# version=1 gen=0 sysname=installer domain=glenda.r9 arch={} nvram=ram-ephemeral rootfs= kernel= unlock=ephemeral digest={digest}\n",
            arch.as_str()
        ),
    )
    .unwrap();
    fs::write(dir.join("digest.blake3"), format!("{digest}\n")).unwrap();
}

fn active_lines(ini: &str) -> Vec<&str> {
    ini.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect()
}

#[test]
fn plan9_menu_emits_underscore_keys_and_retains_the_installer_entry() {
    let entries = vec![
        BootEntry {
            gen_num: 0,
            sysname: "installer".to_owned(),
            arch: Arch::Aarch64,
            nvram: "ram-ephemeral".to_owned(),
            rootfs: None,
            kernel_params: vec!["r9_unlock=ephemeral".to_owned()],
        },
        BootEntry {
            gen_num: 1,
            sysname: "node".to_owned(),
            arch: Arch::Aarch64,
            nvram: "/dev/sdC0/r9nvram".to_owned(),
            rootfs: Some("a".repeat(64)),
            kernel_params: vec!["console=0".to_owned()],
        },
        BootEntry {
            gen_num: 2,
            sysname: "node".to_owned(),
            arch: Arch::X86_64,
            nvram: "/dev/nvme0n1/r9nvram".to_owned(),
            rootfs: None,
            kernel_params: vec!["console=0".to_owned(), "r9_unlock=platform-seed".to_owned()],
        },
    ];
    // The installer entry survives even when the generation window is tiny.
    let ini = synthesize_plan9_ini(&entries, 0, 2);
    assert!(ini.contains("menuitem=gen0000") || ini.contains("menuitem=gen0000"));
    assert!(
        ini.contains(&format!("menuitem=gen0000, {INSTALLER_MENU_LABEL}")),
        "{ini}"
    );
    assert!(ini.contains("menudefault=gen0000,3"), "{ini}");
    assert!(ini.contains("menuitem=gen0002"), "{ini}");
    assert!(ini.contains("menuitem=gen0001"), "{ini}");

    for key in ["r9_generation=", "r9_nvram=", "r9_config=/cfg/r9/configuration.nix"] {
        assert!(ini.contains(key), "missing {key}: {ini}");
    }
    assert!(ini.contains("r9_rootfs="), "{ini}");
    assert!(ini.contains("r9_unlock=ephemeral"), "{ini}");
    assert!(ini.contains("r9_unlock=platform-seed"), "{ini}");
    assert!(ini.contains("r9_config=/cfg/r9/configuration.nix"), "{ini}");

    let active = active_lines(&ini);
    assert!(
        active.iter().all(|line| !line.starts_with("r9.")),
        "active stanza still emits dotted keys: {active:?}"
    );
    assert!(active.iter().any(|line| *line == "r9_generation=gen-0000"));
    assert!(active.iter().any(|line| *line == "r9_nvram=/dev/nvme0n1/r9nvram"));
    assert!(active.iter().any(|line| *line == "r9_rootfs=".to_owned() + &"a".repeat(64)));
    assert!(active.iter().any(|line| *line == "r9_config=/cfg/r9/configuration.nix"));

    // A configured default is honoured once the installer is not the default.
    let configured = synthesize_plan9_ini(&entries, 2, 10);
    assert!(configured.contains("menudefault=gen0002,3"), "{configured}");
    assert!(configured.contains("menuitem=gen0000"), "{configured}");
}

#[test]
fn legacy_dotted_plan9_keys_normalize_to_underscore_keys() {
    let legacy = "\
[menu]
menuitem=gen0001, Plan r9 Generation 0001
[gen0001]
r9.generation=gen-0001
r9.nvram=/dev/sdC0/r9nvram
r9.rootfs=abc
r9.config=/cfg/r9/configuration.nix
r9.unlock=passphrase
console=0
";
    let normalized = normalize_plan9_ini(legacy);
    assert!(normalized.contains("r9_generation=gen-0001"));
    assert!(normalized.contains("r9_nvram=/dev/sdC0/r9nvram"));
    assert!(normalized.contains("r9_rootfs=abc"));
    assert!(normalized.contains("r9_config=/cfg/r9/configuration.nix"));
    assert!(normalized.contains("r9_unlock=passphrase"));
    assert!(!active_lines(&normalized).iter().any(|line| line.starts_with("r9.")));
    assert!(normalized.contains("console=0"));
    assert!(normalized.contains("[menu]"));

    let keys = parse_plan9_ini_keys(legacy);
    assert_eq!(keys.get("r9_generation").map(String::as_str), Some("gen-0001"));
    assert_eq!(keys.get("r9_nvram").map(String::as_str), Some("/dev/sdC0/r9nvram"));
    assert_eq!(keys.get("r9_rootfs").map(String::as_str), Some("abc"));
    assert_eq!(keys.get("r9_config").map(String::as_str), Some("/cfg/r9/configuration.nix"));
    assert_eq!(keys.get("r9_unlock").map(String::as_str), Some("passphrase"));

    assert_eq!(canonical_plan9_key("r9.generation"), Some("r9_generation"));
    assert_eq!(canonical_plan9_key("r9_nvram"), Some("r9_nvram"));
    assert_eq!(canonical_plan9_key("console"), None);
}

#[test]
fn manifest_and_boot_entry_carry_selected_generation_nvram_and_unlock_policy() {
    let evaluated = evaluate("gpu04", "platform-seed", "/dev/nvme0n1/r9nvram");
    let compiled = r9_rebuild::generation::compile_units(1, &evaluated).unwrap();
    let manifest_text =
        r9_rebuild::generation::serialize_manifest(&compiled, &evaluated.spec);
    assert!(manifest_text.contains("unlock=platform-seed"), "{manifest_text}");
    assert!(manifest_text.contains("nvram=/dev/nvme0n1/r9nvram"), "{manifest_text}");
    let parsed = r9_rebuild::generation::parse_manifest(&manifest_text).unwrap();
    assert_eq!(parsed.unlock_policy, UnlockPolicy::PlatformSeed);
    assert_eq!(parsed.nvram, "/dev/nvme0n1/r9nvram");

    let entry = BootEntry::from_manifest(&parsed);
    assert_eq!(entry.nvram, "/dev/nvme0n1/r9nvram");
    assert_eq!(entry.unlock_policy(), UnlockPolicy::PlatformSeed);
    let ini = synthesize_plan9_ini(&[entry], 1, 10);
    assert!(ini.contains("r9_generation=gen-0001"), "{ini}");
    assert!(ini.contains("r9_nvram=/dev/nvme0n1/r9nvram"), "{ini}");
    assert!(ini.contains("r9_config=/cfg/r9/configuration.nix"), "{ini}");
    assert!(ini.contains("r9_unlock=platform-seed"), "{ini}");

    let fragment = compiled.service_files.get("plan9.ini.frag").unwrap();
    assert!(fragment.contains("r9_unlock=platform-seed"), "{fragment}");
}

#[test]
fn install_marker_validation_accepts_only_digest_bound_configured_generations() {
    let digest = "1".repeat(64);
    let rendered = format_install_complete_marker(1, &digest).unwrap();
    assert_eq!(rendered, format!("R9INSTALL01\ngen-0001\n{digest}\n"));
    let marker = parse_install_complete_marker(&rendered).unwrap();
    assert_eq!(marker.generation, "gen-0001");
    assert_eq!(marker.generation_num, 1);
    assert_eq!(marker.digest, digest);

    for bad in [
        String::new(),
        format!("R9BAD\ngen-0001\n{digest}\n"),
        format!("R9INSTALL01\ngen-0000\n{digest}\n"),
        format!("R9INSTALL01\ngen-1\n{digest}\n"),
        "R9INSTALL01\ngen-0001\nnothex\n".to_owned(),
        format!("R9INSTALL01\ngen-0001\n{digest}\nextra\n"),
    ] {
        assert!(parse_install_complete_marker(&bad).is_none(), "{bad:?}");
    }
    assert_eq!(format_install_complete_marker(0, &digest), None);
    assert_eq!(
        InstallCompleteMarker::parse(&format!("R9INSTALL01\ngen-0001\n{}\n", "A".repeat(64))),
        None,
        "marker digest must be lowercase hex"
    );
}

#[test]
fn boot_menu_default_tracks_marker_install_switch_and_rollback() {
    let root = temp_root("menu-defaults");
    let gens = GenerationRoot::new(&root);
    write_installer_generation(&root, Arch::X86_64);

    let gen1 = gens
        .write_generation_numbered(1, &evaluate("node", "platform-seed", "/dev/nvme0n1/r9nvram"))
        .unwrap();
    assert_eq!(gen1.gen_id, "gen-0001");
    gens.write_current(1).unwrap();

    // No marker: gen-0000 is the default even when a caller passes gen-0001,
    // gen-0001 is still listed, and the selected-generation NVRAM/unlock
    // policy is in the stanza.
    gens.write_boot_menu(1, 10).unwrap();
    let direct = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(direct.contains("menudefault=gen0000,3"), "{direct}");
    gens.refresh_boot_menu(10).unwrap();
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains(&format!("menuitem=gen0000, {INSTALLER_MENU_LABEL}")), "{ini}");
    assert!(ini.contains("menudefault=gen0000,3"), "{ini}");
    assert!(ini.contains("menuitem=gen0001"), "{ini}");
    assert!(ini.contains("r9_generation=gen-0001"), "{ini}");
    assert!(ini.contains("r9_nvram=/dev/nvme0n1/r9nvram"), "{ini}");
    assert!(ini.contains("r9_unlock=platform-seed"), "{ini}");
    assert!(ini.contains("r9_config=/cfg/r9/configuration.nix"), "{ini}");
    assert!(!gens.install_complete_path().exists());

    // A marker with a wrong digest is not valid and never changes the default.
    fs::write(gens.install_complete_path(), format!("R9INSTALL01\ngen-0001\n{}\n", "f".repeat(64)))
        .unwrap();
    assert!(gens.read_install_complete().is_none());
    gens.refresh_boot_menu(10).unwrap();
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("menudefault=gen0000,3"), "{ini}");

    // Complete installation: marker binds gen-0001's digest; default becomes gen-0001.
    let marker = gens.mark_install_complete(1, 10).unwrap();
    assert_eq!(marker.generation, "gen-0001");
    assert_eq!(marker.digest, gens.generation_digest(1).unwrap());
    assert_eq!(fs::read_to_string(gens.install_complete_path()).unwrap(), marker.render());
    assert_eq!(gens.read_install_complete().as_ref(), Some(&marker));
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("menudefault=gen0001,3"), "{ini}");
    assert!(ini.contains("menuitem=gen0000"), "{ini}");

    // Switch to gen-0002 refreshes both marker and menu default.
    gens.write_generation_numbered(2, &evaluate("node", "passphrase", "/dev/sdC0/r9nvram"))
        .unwrap();
    gens.write_current(2).unwrap();
    gens.refresh_boot_menu_for_current(10).unwrap();
    let marker2 = gens.read_install_complete().expect("marker synced to current");
    assert_eq!(marker2.generation, "gen-0002");
    assert_eq!(marker2.digest, gens.generation_digest(2).unwrap());
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("menudefault=gen0002,3"), "{ini}");
    assert!(ini.contains("r9_unlock=passphrase"), "{ini}");
    assert!(ini.contains("menuitem=gen0000"), "{ini}");

    // Rollback refreshes default and marker back to gen-0001.
    gens.write_current(1).unwrap();
    gens.refresh_boot_menu_for_current(10).unwrap();
    let rolled = gens.read_install_complete().unwrap();
    assert_eq!(rolled.generation, "gen-0001");
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("menudefault=gen0001,3"), "{ini}");
    assert!(ini.contains("menuitem=gen0000"), "{ini}");

    // A torn pointer after a valid marker is still a validation failure (not a
    // silently trusted marker).
    let good_marker = gens.read_install_complete().unwrap();
    fs::write(gens.current_path(), "gen-").unwrap();
    gens.refresh_boot_menu(10).unwrap();
    // Marker validation itself is still valid; menu default falls back to it.
    let ini = fs::read_to_string(gens.plan9_ini_path()).unwrap();
    assert!(ini.contains("menudefault=gen0001,3"), "{ini}");
    assert_eq!(gens.read_install_complete().unwrap(), good_marker);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn installer_generation_is_never_pruned_or_a_normal_rollback_target() {
    let root = temp_root("prune-rollback");
    let gens = GenerationRoot::new(&root);
    write_installer_generation(&root, Arch::X86_64);
    gens.write_generation_numbered(1, &evaluate("node", "passphrase", "/dev/sdC0/r9nvram"))
        .unwrap();
    gens.write_generation_numbered(2, &evaluate("node", "passphrase", "/dev/sdC0/r9nvram"))
        .unwrap();
    gens.write_current(2).unwrap();

    assert!(gens.list().contains(&INSTALLER_GEN_NUM));
    assert_eq!(gens.rollback_target(None).unwrap(), 1);
    assert!(matches!(
        gens.rollback_target(Some("gen-0000")).unwrap_err(),
        GenerationError::UnknownGeneration(_)
    ));
    let removed = gens.prune(1, &[2]).unwrap();
    assert!(!removed.contains(&INSTALLER_GEN_NUM), "gen-0000 must be retained: {removed:?}");
    assert!(gens.gen_path(INSTALLER_GEN_NUM).exists());
    assert!(!gens.gen_path(1).exists());

    let only_installer_root = temp_root("only-installer");
    let only = GenerationRoot::new(&only_installer_root);
    write_installer_generation(&only_installer_root, Arch::X86_64);
    assert!(matches!(
        only.rollback_target(None).unwrap_err(),
        GenerationError::NoPreviousGeneration
    ));
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&only_installer_root);
}

#[test]
fn fixture_scripts_and_image_assembly_wire_installer_routing_and_minimal_namespace() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(5).expect("repo root");
    let bootstrap_a =
        fs::read_to_string(repo.join("xtask/fixtures/root/build/aarch64/r9-bootstrap")).unwrap();
    let bootstrap_x =
        fs::read_to_string(repo.join("xtask/fixtures/root/build/x86_64/r9-bootstrap")).unwrap();
    for script in [&bootstrap_a, &bootstrap_x] {
        assert!(script.contains("/cfg/r9/generations/gen-0000/installer.manifest"));
        assert!(script.contains("/cfg/r9/install-complete"));
        assert!(script.contains("R9INSTALL01"));
        assert!(script.contains("r9-rebuild install"));
        let installer_guard = script.find("if($bin/test -e $installer)").unwrap();
        let legacy_install = script.find("r9-rebuild install --config").unwrap();
        assert!(
            installer_guard < legacy_install,
            "installer guard must precede legacy auto-install"
        );
        // Explicit gen-0000 selection routes without touching configuration install.
        assert!(script.contains("gen-0000"));
    }

    let rcmain = fs::read_to_string(repo.join("xtask/fixtures/root/rc/lib/rcmain")).unwrap();
    for needle in [
        "fn r9_boot_route",
        "fn r9_installer_session",
        "/cfg/r9/generations/gen-0000/installer.manifest",
        "/cfg/r9/install-complete",
        "R9INSTALL01",
        "r9.generation",
        "'#e/r9_generation'",
        "'#e/r9.generation'",
        "'#e/r9_nvram'",
        "'#e/r9.nvram'",
        "boot-activate --gen $r9_activate_gen --nvram $r9_activate_nvram",
        "gen-0000",
    ] {
        assert!(rcmain.contains(needle), "rcmain missing {needle}");
    }
    let session_start = rcmain.find("fn r9_installer_session {").unwrap();
    let session_end = rcmain[session_start..].find("\n}\n").unwrap() + session_start;
    let session = &rcmain[session_start..session_end];
    assert!(session.contains("bind -b /cfg/r9/generations/gen-0000/sw/$cputype/bin /bin"));
    assert!(session.contains("/bin/factotum"));
    assert!(session.contains("exec /bin/inst"));
    // The gen-0000 GUI installer runs rio on a disposable preview copy of the
    // gen-0000 desktop.cfg in /tmp, but the session still binds no network
    // devices and starts no desktop login.  gen-0000 itself stays untouched.
    assert!(session.contains(
        "/bin/cat /cfg/r9/generations/gen-0000/svc/desktop.cfg > /tmp/r9-inst-preview.cfg"
    ));
    assert!(session.contains("/bin/rio -c /tmp/r9-inst-preview.cfg"));
    assert!(!session.contains("/bin/rio -c /cfg/r9/generations/gen-0000/svc/desktop.cfg"));
    assert!(!session.lines().any(|line| {
        let line = line.trim();
        line.starts_with("bind #I") || line.starts_with("bind -a #l")
    }));
    // A display-only rio launcher is allowed for the GUI wizard, but it must
    // stay conditional on /dev/draw and the staged gen-0000 desktop.cfg, and
    // the console installer must remain the fallback.
    for line in session.lines() {
        let line = line.trim();
        if line.contains("rio") {
            assert!(
                line.starts_with("#")
                    || line.starts_with("if(/bin/test")
                    || line.starts_with("/bin/rio")
                    || line.contains("rio exited"),
                "unexpected rio use in installer session: {line}"
            );
        }
    }
    assert!(!session.contains("fbcons"));
    assert!(!session.contains("r9_activate"));

    for name in ["termrc", "cpurc"] {
        let script =
            fs::read_to_string(repo.join("xtask/fixtures/root/rc/launch-base").join(name)).unwrap();
        assert!(script.contains("r9_boot_route"), "{name}");
        assert!(script.contains("r9_installer_session"), "{name}");
        let route = script.find("r9_boot_route\n").unwrap();
        let factotum = script.find("\n/bin/factotum\n").unwrap();
        assert!(route < factotum, "{name}: installer route must precede desktop/cpu startup");
    }

    let image = fs::read_to_string(repo.join("nix/launch/image.nix")).unwrap();
    for needle in [
        "installerMode",
        "installer.manifest",
        "gen-0000",
        "r9_unlock=ephemeral",
        "installer.namespace",
        "inst",
        "factotum",
        "meshsetup",
        "nettools",
        "ip/ipconfig",
        "install-complete",
    ] {
        assert!(image.contains(needle), "image.nix missing {needle}");
    }
}

#[test]
fn factory_reset_seeded_roots_run_live_genesis_without_retrying_failed_activation() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(5).expect("repo root");
    for arch in ["aarch64", "x86_64"] {
        let script =
            fs::read_to_string(repo.join(format!("xtask/fixtures/root/build/{arch}/r9-bootstrap")))
                .unwrap();
        assert!(script.contains("/cfg/r9/installer/factory-reset.state"), "{arch}");
        assert!(script.contains("phase=seeded"), "{arch}");
        assert!(script.contains("last_error=*"), "{arch}");
        assert!(script.contains("r9-rebuild install --config $config --yes"), "{arch}");
        let installer_guard = script.find("if($bin/test -e $installer)").unwrap();
        let live_genesis = script.find("/cfg/r9/installer/factory-reset.state").unwrap();
        let init_exec = script.rfind("exec $init $*").unwrap();
        assert!(installer_guard < live_genesis && live_genesis < init_exec, "{arch}");
    }
    let rcmain = fs::read_to_string(repo.join("xtask/fixtures/root/rc/lib/rcmain")).unwrap();
    for needle in [
        "/cfg/r9/installer/factory-reset.state",
        "phase=seeded",
        "last_error=*",
        "r9_boot_factory_seeded",
    ] {
        assert!(rcmain.contains(needle), "rcmain missing {needle}");
    }
    let live =
        fs::read_to_string(repo.join("xtask/fixtures/root/rc/install/r9-live-genesis")).unwrap();
    assert!(live.contains("last_error"));
    assert!(live.contains("r9-rebuild install"));
}
