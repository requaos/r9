use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use inst::catalog::{
    PackageClosure, PreErasurePackageStager, StagingContract, TestPackageStager,
};
use inst::model::{
    ConnectivityStatus, Ipv4Mode, LinkKind, NetworkIntegration, NetworkState, PackageSource,
    PlacementGeometry, StartupPlacement, WifiScanEntry, WifiSecurity,
};
use inst::secret::{SecretString, WizardSecrets};
use inst::wizard::{
    GIB, HardwareInventory, ProbedDisk, ProbedNic, RESET_CONFIRM_PHRASE, TopologyChoice,
    WizardCore, emit_hardware_nix_with_network, plan_disk_partitions,
};
use r9_nixcfg::r9_desktop_config::{ColorRole, FontSource, GeometryValue};
use r9_nixcfg::schema::EnrollmentMethod;

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        cpu_cores: 8,
        total_ram_mib: 16384,
        has_venus_gpu: true,
        has_draw: true,
        has_vmm: true,
        has_audio: true,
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
    let path = std::env::temp_dir().join(format!(
        "r9i-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() % 1_000_000
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn ready_core(label: &str) -> WizardCore {
    let mut core = WizardCore::new(inventory(), temp_stage(label));
    core.set_first_user_password("console-pass-1", "console-pass-1").unwrap();
    core
}

#[test]
fn first_user_defaults_validation_and_nix_emission_keep_changes_out_of_nix() {
    let mut core = WizardCore::new(inventory(), temp_stage("user"));
    assert_eq!(core.first_user.username, "glenda");
    assert_eq!(core.first_user.uid, "1000");
    assert_eq!(core.first_user.home, "/usr/glenda");
    assert!(!core.user_password_set());
    assert!(core.set_first_user_password("first-pass", "different-pass").is_err());
    assert!(!core.user_password_set());
    assert_eq!(core.last_password_error.as_deref(), Some("password confirmation does not match"));
    assert!(
        core.identity_errors()
            .iter()
            .any(|error| error.contains("password confirmation"))
    );
    core.set_first_user_password("first-pass", "first-pass").unwrap();
    assert!(core.user_password_set());
    assert!(core.last_password_error.is_none());

    assert!(core.set_first_user_username("Bad Name").is_err());
    core.set_first_user_username("alice").unwrap();
    core.set_first_user_uid("1001").unwrap();
    assert_eq!(core.first_user.home, "/usr/alice");
    assert!(core.set_first_user_uid("0").is_err());
    assert!(core.set_first_user_uid("01").is_err());
    assert!(core.set_first_user_uid("18446744073709551616").is_err());
    core.set_first_user_uid("18446744073709551615").unwrap();
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert_eq!(
        evaluated.spec.users.principals.get("alice").unwrap().uid,
        "18446744073709551615"
    );
    core.set_first_user_uid("1001").unwrap();
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    let user = evaluated.spec.users.users.get("alice").unwrap();
    assert_eq!(user.home, "/usr/alice");
    let principal = evaluated.spec.users.principals.get("alice").unwrap();
    assert_eq!(principal.uid, "1001");
    assert!(!core.config_nix_buf.contains("console-pass-1"));
    assert!(!core.config_nix_buf.contains("first-pass"));
    assert!(!core.hardware_nix_buf.contains("first-pass"));
    assert!(core.secrets_absent_from_nix());
    assert!(!format!("{:?}", core.secrets).contains("first-pass"));
    assert!(!format!("{:?}", SecretString::new("secret-dbg")).contains("secret-dbg"));
    assert!(format!("{:?}", SecretString::new("secret-dbg")).contains("redacted"));
    let secrets = WizardSecrets::default();
    assert!(!format!("{:?}", secrets).contains("console-pass-1"));

    // Password change on re-entry requires a fresh secret, never reuse.
    core.set_first_user_password("second-pass", "second-pass").unwrap();
    assert!(core.secrets.user_password().unwrap().expose_secret() == "second-pass");
    core.set_first_user_password("", "").unwrap_err();
    assert!(core.user_password_set());
    core.change_first_user_password("third-pass", "third-pass").unwrap();
    assert_eq!(core.secrets.user_password().unwrap().expose_secret(), "third-pass");
    assert!(!core.config_nix_buf.contains("third-pass"));
}

#[test]
fn desktop_settings_emit_review_exact_changes_and_validate() {
    let mut core = ready_core("desktop");
    let baseline = core.desktop_changes();
    // The standalone preset enables desktop with defaults; review only lists
    // values different from schema defaults (enable itself is included).
    assert!(baseline.iter().all(|change| change.option_path.starts_with("services.desktop.")));
    assert!(baseline.iter().any(|change| change.option_path == "services.desktop.enable"
        && change.value == "true"));

    core.set_desktop_theme_preset("dark").unwrap();
    core.set_desktop_accent_color(ColorRole::FocusBorder, "#65D9BF").unwrap();
    core.set_desktop_font(
        FontSource::Ttf,
        Some("/lib/font/ttf/JetBrainsMonoNerdFontMono-Regular.ttf".to_owned()),
        14,
        "bold",
        true,
        3,
        vec!["/lib/font/ttf/Fallback.ttf".to_owned()],
    )
    .unwrap();
    core.set_desktop_wallpaper(Some("/lib/wallpaper/shore.png".to_owned()), "fill").unwrap();
    core.set_desktop_drop_shadow(true, 10, 40, -3, 7).unwrap();
    core.set_desktop_window_opacity(100, 85).unwrap();
    core.set_desktop_scroll(5, true, false, true).unwrap();
    core.set_desktop_mouse_bindings(vec!["ctrl+right=button2".to_owned()]).unwrap();
    core.set_virtual_desktops(true, 6).unwrap();
    let mut bar = core.desktop.bar.clone();
    bar.enable = true;
    bar.position = "t".to_owned();
    bar.separator = " :: ".to_owned();
    bar.width = 300;
    bar.date_format = "%H:%M".to_owned();
    bar.show_swap = false;
    core.set_desktop_bar(bar).unwrap();
    assert!(core.contributor_enabled("desktop-bar"));

    let changes = core.desktop_changes();
    let changed_paths: Vec<&str> = changes.iter().map(|change| change.option_path.as_str()).collect();
    for path in [
        "services.desktop.theme.preset",
        "services.desktop.theme.colors.focusBorder",
        "services.desktop.shell.font.source",
        "services.desktop.shell.font.path",
        "services.desktop.shell.font.size",
        "services.desktop.shell.font.weight",
        "services.desktop.shell.font.antialias",
        "services.desktop.shell.font.scale",
        "services.desktop.shell.font.fallbackPaths",
        "services.desktop.background.image",
        "services.desktop.background.fit",
        "services.desktop.effects.dropShadow.enable",
        "services.desktop.effects.dropShadow.radius",
        "services.desktop.effects.dropShadow.opacity",
        "services.desktop.effects.dropShadow.offsetX",
        "services.desktop.effects.dropShadow.offsetY",
        "services.desktop.effects.windowOpacity.unfocused",
        "services.desktop.input.scroll.linesPerStep",
        "services.desktop.input.scroll.invert",
        "services.desktop.input.scroll.followsPointer",
        "services.desktop.input.mouse.bindings",
        "services.desktop.vdbar.localWorkspaces",
        "services.desktop.bar.position",
        "services.desktop.bar.separator",
        "services.desktop.bar.width",
        "services.desktop.bar.dateFormat",
        "services.desktop.bar.showSwap",
    ] {
        assert!(changed_paths.contains(&path), "review missing {path}: {changed_paths:?}");
    }
    let preset = changes
        .iter()
        .find(|change| change.option_path == "services.desktop.theme.preset")
        .unwrap();
    assert_eq!(preset.value, "\"dark\"");
    assert_eq!(preset.default_value, "\"plan9-classic\"");

    let evaluated = core.validate_layer2_nixcfg().unwrap();
    let desktop = &evaluated.spec.services.desktop;
    assert_eq!(desktop.settings.theme.preset.as_str(), "dark");
    assert_eq!(
        desktop.settings.theme.colors.get(&ColorRole::FocusBorder).unwrap().raw,
        "#65D9BF"
    );
    assert_eq!(desktop.settings.shell.font.source, FontSource::Ttf);
    assert_eq!(desktop.settings.shell.font.size, 14);
    assert_eq!(desktop.settings.shell.font.weight.as_str(), "bold");
    assert!(desktop.settings.shell.font.antialias);
    assert_eq!(desktop.settings.shell.font.scale, 3);
    assert_eq!(desktop.settings.background.image.as_deref(), Some("/lib/wallpaper/shore.png"));
    assert!(desktop.settings.effects.drop_shadow.enable);
    assert_eq!(desktop.settings.effects.opacity_unfocused, 85);
    assert_eq!(desktop.settings.scroll.lines_per_step, r9_nixcfg::r9_desktop_config::ScrollStep::Lines(5));
    assert_eq!(desktop.settings.mouse.bindings.len(), 1);
    assert_eq!(desktop.bar.position, "t");
    assert!(desktop.bar.enable);
    assert_eq!(desktop.local_workspaces, 6);
    assert!(evaluated.spec.environment.source_trees.contains(&"r9-nerd-fonts".to_owned()));
    assert!(evaluated.spec.environment.source_trees.contains(&"r9-wallpapers".to_owned()));
    // Invalid desktop values are rejected through the schema validator.
    assert!(core.set_desktop_theme_preset("not-a-preset").is_err());
    assert!(core.set_desktop_drop_shadow(true, 99, 40, 0, 0).is_err());
}

#[test]
fn startup_placements_are_normalized_clamped_and_schema_valid() {
    let mut core = ready_core("layout");
    core.select_auto_start_app("app.stats").unwrap();
    core.select_auto_start_app("app.acme").unwrap();
    assert_eq!(core.startup_windows().len(), 2);
    for window in core.startup_windows() {
        assert!(matches!(window.x, GeometryValue::Text(_)));
        assert!(matches!(window.width, GeometryValue::Text(_)));
    }
    let stats = core.placement_for_app("app.stats").unwrap();
    assert_eq!(stats.command, "stats");
    assert_eq!(stats.label.as_deref(), Some("Stats"));
    assert_eq!(stats.workspace, 0);
    assert_eq!(stats.geometry.mode(), inst::model::PlacementGeometryMode::Normalized);

    let mut moved = stats.clone();
    moved.move_by(100, 100);
    moved.resize_by(200, 200);
    moved.clamp_to_bounds(1920, 1080);
    match moved.geometry {
        PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => {
            assert!(x_pct as u16 + width_pct as u16 <= 100);
            assert!(y_pct as u16 + height_pct as u16 <= 100);
            assert!(width_pct >= 1 && height_pct >= 1);
        }
        other => panic!("expected normalized, got {other:?}"),
    }
    moved.set_workspace(3).unwrap();
    assert!(moved.set_workspace(65).is_err());
    moved.set_z_order(7);
    core.update_placement(moved.clone()).unwrap();
    let windows = core.startup_windows();
    let saved = windows.iter().find(|window| window.command == "stats").unwrap();
    assert_eq!(saved.workspace, 3);
    assert_eq!(saved.label.as_deref(), Some("Stats"));
    // Both apps remain represented and schema validation passes.
    assert!(windows.iter().any(|window| window.command == "acme"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert_eq!(evaluated.spec.services.desktop.startup_windows.len(), 2);
    let spec_stats = evaluated
        .spec
        .services
        .desktop
        .startup_windows
        .iter()
        .find(|window| window.command == "stats")
        .unwrap();
    assert_eq!(spec_stats.workspace, 3);
    assert_eq!(spec_stats.label.as_deref(), Some("Stats"));
    // Pixel mode is accepted and validated.
    let mut pixel = StartupPlacement::pixels(
        Some("app.acme".to_owned()),
        "acme",
        Some("Acme".to_owned()),
        1,
        40,
        50,
        640,
        480,
    );
    pixel.clamp_to_bounds(1280, 720);
    let (px, py, pw, ph) = pixel.preview_rect(1280, 720);
    assert!(px + pw <= 1280 && py + ph <= 720);
    assert!(pixel.to_startup_window().is_ok());
    core.update_placement(pixel).unwrap();
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.services.desktop.startup_windows.iter().any(|window| {
        window.command == "acme"
            && matches!(window.width, GeometryValue::Px(640))
    }));

    // Invalid placement rows are rejected before emission.
    let mut invalid = stats.clone();
    invalid.command.clear();
    assert!(core.set_startup_placements(vec![invalid.clone()]).is_err());
    invalid.command = "x".to_owned();
    invalid.workspace = 100;
    assert!(core.set_startup_placements(vec![invalid.clone()]).is_err());
    invalid.workspace = 0;
    invalid.label = Some("l".repeat(100));
    assert!(core.set_startup_placements(vec![invalid]).is_err());

    // Removing an app removes its placement/window.
    core.deselect_auto_start_app("app.stats").unwrap();
    assert!(core.startup_windows().iter().all(|window| window.command != "stats"));
}

#[test]
fn storage_generation_review_and_cleanup_plan_cover_factory_reset() {
    let core = ready_core("review");
    let review = core.review();
    assert_eq!(review.topology, "standalone");
    assert_eq!(review.storage.target_disk.as_deref(), Some("/dev/nvme0n1"));
    assert_eq!(review.storage.new_generation_id, "gen-0001");
    assert_eq!(review.storage.default_boot_generation, "gen-0001");
    assert!(review.storage.preserves_installer_generation);
    let names: Vec<&str> = review.storage.layout.iter().map(|(name, _, _)| name.as_str()).collect();
    assert_eq!(names, vec!["9fat", "r9nvram", "swap", "isect0", "arenas0", "fossil"]);
    assert!(review.storage.cleanup.iter().any(|item| item.target.contains("4 MiB")
        && item.kind == "nvram"
        && !item.preserved));
    for expected in [
        "/adm/mesh",
        "/usr",
        "/cfg/r9/current",
        "/cfg/r9/generations",
        "Wi-Fi",
        "tickets",
    ] {
        assert!(
            review.storage.cleanup.iter().any(|item| item.target.contains(expected)),
            "cleanup missing {expected}"
        );
    }
    assert!(review.storage.cleanup.iter().any(|item| item.kind == "installer" && item.preserved));
    assert!(review.hardware_nix.contains("system.arch = \"x86_64\""));
    assert!(review.configuration_nix.contains("imports = [ ./hardware.nix ];"));
    assert_eq!(review.hardware_nix, core.hardware_nix_buf);
    assert_eq!(review.configuration_nix, core.config_nix_buf);
    assert!(review.secrets_absent_from_nix);
    assert!(review.package_closure.contains_system("rio"));
    assert!(review.package_closure.contains_initrd("boot"));
    assert!(review.package_closure.contains_initrd("fossilsrv"));
    assert!(review.package_closure.contains_source("r9-fonts"));
    // The exact Nix review is valid for the schema.
    assert!(core.validate_layer2_nixcfg().is_ok());
}

#[test]
fn validate_and_stage_provides_closure_manifest_and_pre_erasure_contract() {
    let mut core = ready_core("stage");
    let pubkey = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
    core.set_package_index_pubkey(Some(pubkey)).unwrap();
    let staged = core.validate_and_stage().unwrap();
    assert_eq!(staged.digest, core.last_validation.clone().unwrap());
    assert_eq!(staged.closure.arch, "x86_64");
    assert!(staged.closure.contains_system("coreutils"));
    assert!(staged.closure.contains_system("rio"));
    assert!(staged.closure.contains_initrd("boot"));
    assert!(staged.closure.contains_source("r9-fonts"));
    assert_eq!(staged.closure.pkg_index_pubkey.as_deref(), Some(pubkey));
    assert_eq!(staged.contract.index_path, core.stage_dir.join("pkgs.idx"));
    assert_eq!(staged.contract.store_dir, core.stage_dir.join("pkgs-store"));
    assert_eq!(staged.contract.verified_path, core.stage_dir.join("pkgs.verified"));
    assert_eq!(staged.contract.closure_path, core.stage_dir.join("closure.manifest"));
    assert!(staged.contract.closure_path.is_file());
    let manifest = fs::read_to_string(&staged.contract.closure_path).unwrap();
    assert!(manifest.starts_with("R9INSTCLOSURE1\n"));
    assert!(manifest.contains(&format!("pkgIndexPubkey={pubkey}\n")));
    assert!(!manifest.contains("console-pass-1"));
    assert!(!staged.configuration_nix.contains("console-pass-1"));
    assert!(!staged.hardware_nix.contains("console-pass-1"));
    assert!(staged.configuration_nix.contains(&format!("system.pkgIndexPubkey = \"{pubkey}\";")));
    assert_eq!(core.staging_contract().closure, staged.closure);
    assert_eq!(core.pre_erasure_package_staging_contract().stage_dir, core.stage_dir);

    // The pre-erasure package contract verifies index, blobs and marker.
    TestPackageStager.stage_packages(&staged.contract).unwrap();
    let verified = staged.contract.validate_staged_packages().unwrap();
    assert_eq!(verified.len(), staged.closure.all_selected_names().len());
    assert!(staged.contract.blob_path(&verified[0].score_hex).is_file());
    // Missing blob fails closed.
    fs::remove_file(staged.contract.blob_path(&verified[0].score_hex)).unwrap();
    assert!(staged.contract.validate_staged_packages().is_err());

    // Layer 3/4 hooks are invoked with the exact closure/contract.
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let resolver_calls = calls.clone();
    let resolver = move |closure: &PackageClosure, contract: &StagingContract| {
        resolver_calls.borrow_mut().push(format!(
            "resolver:{}:{}",
            closure.arch,
            contract.index_path.file_name().unwrap().to_string_lossy()
        ));
        Ok(())
    };
    let checker_calls = calls.clone();
    let checker = move |evaluated: &r9_nixcfg::EvaluatedGeneration, closure: &PackageClosure| {
        checker_calls.borrow_mut().push(format!(
            "checker:{}:{}",
            evaluated.spec.sysname,
            closure.all_selected_names().len()
        ));
        Ok(())
    };
    let staged_with_hooks = core
        .validate_and_stage_with_contract(&resolver, &checker, &TestPackageStager)
        .unwrap();
    let recorded = calls.borrow().clone();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert!(recorded[0].starts_with("checker:desk:"));
    assert!(recorded[1].starts_with(&format!("resolver:x86_64:pkgs.idx")));
    assert_eq!(staged_with_hooks.closure, staged.closure);
    assert!(staged_with_hooks.contract.validate_staged_packages().is_ok());
}

#[test]
fn validator_layers_fail_closed_before_erasure() {
    // Layer 1: an enabled contributor with a missing prerequisite is caught.
    let mut broken = ready_core("layers");
    broken.set_contributor_enabled("dmz-enroll", true).unwrap();
    broken.enabled_contributors.remove("mesh-authority");
    let error = broken.validate_layer1_contributor_closure().unwrap_err();
    assert!(error.contains("requires contributor 'mesh-authority'"), "{error}");

    // Layer 2: invalid user-edited Nix blocks staging.
    let mut bad = ready_core("layers-bad");
    bad.on_user_edited_config_nix("{ not nix".to_owned());
    assert!(bad.validate_layer1_contributor_closure().is_ok());
    assert!(bad.validate_layer2_nixcfg().is_err());
    assert!(bad.validate_and_stage().is_err());

    // Layer 3: resolver failure blocks the full hook path.
    let mut core = ready_core("layers3");
    let fail_resolver = |_closure: &PackageClosure, _contract: &StagingContract| -> Result<(), String> {
        Err("bad signature".to_owned())
    };
    let pass_checker = |_evaluated: &r9_nixcfg::EvaluatedGeneration, _closure: &PackageClosure| Ok(());
    let error = core.validate_and_stage_with_hooks(&fail_resolver, &pass_checker).unwrap_err();
    assert!(error.contains("bad signature"), "{error}");

    // Layer 4: checker failure blocks the full hook path.
    let pass_resolver = |_closure: &PackageClosure, _contract: &StagingContract| Ok(());
    let fail_checker = |_evaluated: &r9_nixcfg::EvaluatedGeneration, _closure: &PackageClosure| {
        Err("unit binary missing".to_owned())
    };
    let error = core.validate_and_stage_with_hooks(&pass_resolver, &fail_checker).unwrap_err();
    assert!(error.contains("unit binary missing"), "{error}");

    // Missing password blocks readiness/staging before any erase.
    let mut no_password = WizardCore::new(inventory(), temp_stage("layers4"));
    let error = no_password.validate_and_stage().unwrap_err();
    assert!(error.contains("password"), "{error}");
}

#[test]
fn factory_reset_argv_is_distinct_and_requires_explicit_confirmation() {
    let mut core = ready_core("argv");
    // Additive install argv continues to work without reset authorization.
    let install = core.install_argv("/bin/r9-rebuild").unwrap();
    assert_eq!(install[1], "install");
    assert_eq!(install.last().unwrap(), "--yes");

    let error = core.factory_reset_argv("/bin/r9-rebuild").unwrap_err();
    assert!(error.contains("confirmation"), "{error}");
    assert!(core.confirm_destructive_reset(true, "").is_ok());
    let argv = core.factory_reset_argv("/bin/r9-rebuild").unwrap();
    assert_eq!(argv[1], "factory-reset");
    assert_ne!(argv, install);
    assert!(argv.iter().all(|element| element.len() <= inst::wizard::MAX_SAFE_ARGV_LEN));
    assert!(argv.contains(&"--confirm-reset".to_owned()));
    assert!(!argv.contains(&"--yes".to_owned()));
    assert!(argv.windows(2).any(|pair| pair == ["--stage-dir", core.stage_dir.to_str().unwrap()]));
    assert!(argv.windows(2).any(|pair| pair == ["--disk", "/dev/nvme0n1"]));

    // gen-0000 re-entry requires the typed phrase in addition to checkbox.
    let mut reentry = WizardCore::new_reentry(inventory(), "/tmp/r9i-reentry");
    assert!(reentry.reentry);
    assert!(reentry.confirm_destructive_reset(true, "").is_err());
    assert!(reentry.confirm_destructive_reset(true, "erase").is_err());
    assert!(reentry.confirm_destructive_reset(true, RESET_CONFIRM_PHRASE).is_ok());
    let argv = reentry.factory_reset_argv("/bin/r9-rebuild").unwrap();
    assert_eq!(argv[1], "factory-reset");
    reentry.revoke_reset_authorization();
    assert!(reentry.factory_reset_argv("/bin/r9-rebuild").is_err());

    // Long stage paths still obey the 96-byte exec argument cap.
    core.stage_dir = PathBuf::from(format!("/tmp/{}", "x".repeat(120)));
    let error = core.factory_reset_argv("/bin/r9-rebuild").unwrap_err();
    assert!(error.contains("safe cap"), "{error}");
    let error = core.install_argv("/bin/r9-rebuild").unwrap_err();
    assert!(error.contains("safe cap"), "{error}");
}

#[test]
fn join_topology_selects_bundle_sas_groups_and_generates_no_ca() {
    let mut core = ready_core("join");
    core.apply_topology_preset(TopologyChoice::JoinExistingDomain);
    core.set_join_authority_material(
        "acme.r9",
        "1a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001",
        Some("tcp!authority.example!9999"),
    )
    .unwrap();
    core.select_join_bundle("/cfg/r9/approved.r9join");
    assert_eq!(core.join_method, EnrollmentMethod::OfflineBundle);
    assert!(!core.generates_ca());
    let errors = core.identity_errors();
    assert!(errors.iter().any(|error| error.contains("SAS")));
    assert!(errors.iter().any(|error| error.contains("groups")));
    let sas = inst::wizard::SasFingerprint {
        hex_code: "abcd-ef01".to_owned(),
        word_code: "ACME-ARENA-ATLAS-BEACON".to_owned(),
    };
    core.set_join_sas(sas.clone());
    assert!(core.confirm_join_sas("abcd-ef01"));
    assert!(core.confirm_join_groups(vec!["compute".to_owned(), "members".to_owned()]).is_ok());
    assert!(core.identity_errors().is_empty());
    core.secrets.set_join_enrollment_secret("enrollment-psk-secret");
    core.validate_layer2_nixcfg().unwrap();
    assert!(core.config_nix_buf.contains("mesh.join"));
    assert!(!core.config_nix_buf.contains("mesh.authority"));
    assert!(core.config_nix_buf.contains("enrollmentMethod = \"offline-bundle\""));
    assert!(core.config_nix_buf.contains("bundleFile = \"/cfg/r9/approved.r9join\""));
    assert!(core.config_nix_buf.contains("requestedGroups = [ \"compute\" \"members\" ]"));
    assert!(!core.config_nix_buf.contains("enrollment-psk-secret"));
    assert!(core.secrets_absent_from_nix());
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.join.enable);
    assert!(!evaluated.spec.authority.enable);
    assert_eq!(evaluated.spec.join.enrollment_method, EnrollmentMethod::OfflineBundle);
    assert_eq_strings(
        &evaluated.spec.join.requested_groups,
        &["compute".to_owned(), "members".to_owned()],
    );
}

fn assert_eq_strings(left: &[String], right: &[String]) {
    assert_eq!(left, right);
}

struct MockNetwork {
    sealed: Rc<RefCell<bool>>,
    applied: Rc<RefCell<u32>>,
}

impl NetworkIntegration for MockNetwork {
    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiScanEntry>, String> {
        assert_eq!(interface, "wlan0");
        Ok(vec![
            WifiScanEntry {
                ssid: "TestNet".to_owned(),
                security: WifiSecurity::Wpa2Psk,
                signal_dbm: -42,
                channel: 6,
            },
            WifiScanEntry {
                ssid: "Guest".to_owned(),
                security: WifiSecurity::Open,
                signal_dbm: -60,
                channel: 11,
            },
        ])
    }

    fn check_connectivity(&mut self, state: &NetworkState) -> Result<ConnectivityStatus, String> {
        assert!(state.nic("wlan0").is_some());
        Ok(ConnectivityStatus {
            address_assigned: true,
            gateway_reachable: true,
            dns_resolved: true,
            package_source_reachable: true,
        })
    }

    fn apply(&mut self, state: &NetworkState) -> Result<(), String> {
        assert!(state.validate().is_ok());
        *self.applied.borrow_mut() += 1;
        Ok(())
    }

    fn seal_secrets(
        &mut self,
        state: &NetworkState,
        secrets: &WizardSecrets,
        _stage_dir: &std::path::Path,
    ) -> Result<(), String> {
        let has_wifi = state
            .nic("wlan0")
            .and_then(|nic| nic.wifi.as_ref())
            .and_then(|wifi| wifi.password.as_ref())
            .is_some_and(|secret| !secret.is_empty());
        let has_user = secrets.user_password().is_some();
        *self.sealed.borrow_mut() = has_wifi || has_user;
        Ok(())
    }
}

#[test]
fn network_integration_hook_scans_wifi_checks_connectivity_and_seals_secrets() {
    let mut hw = inventory();
    hw.nics.push(ProbedNic {
        name: "wlan0".to_owned(),
        mac: "52:54:00:aa:bb:cc".to_owned(),
        link_up: true,
        wireless: true,
    });
    let mut core = WizardCore::new(hw, temp_stage("nethook"));
    core.set_first_user_password("pw-user-secret", "pw-user-secret").unwrap();
    core.refresh_nics_from_hardware();
    assert_eq!(core.enumerate_nics().len(), 2);
    assert_eq!(core.enumerate_nics()[1].kind, LinkKind::Wireless);
    let sealed = Rc::new(RefCell::new(false));
    let applied = Rc::new(RefCell::new(0));
    let mut mock = MockNetwork { sealed: sealed.clone(), applied: applied.clone() };
    let entries = core.scan_wifi("wlan0", &mut mock).unwrap();
    assert_eq!(entries.len(), 2);
    core.select_scanned_wifi("wlan0", "TestNet", Some("wifi-pass-secret")).unwrap();
    let status = core.check_connectivity(&mut mock).unwrap();
    assert!(status.all_ok());
    assert_eq!(core.network.connectivity, status);
    core.apply_network(&mut mock).unwrap();
    assert_eq!(*applied.borrow(), 1);
    mock.seal_secrets(&core.network, &core.secrets, &core.stage_dir).unwrap();
    assert!(*sealed.borrow());
    // Per-NIC IPv6 SLAAC/RA and static/DHCP coexist in the model and hardware.nix.
    core.set_nic_ipv6("wlan0", false, false, false).unwrap();
    assert!(!core.network.nic("wlan0").unwrap().ipv6_slaac);
    core.set_nic_ipv4(
        "ether0",
        Ipv4Mode::Static {
            address: "10.0.0.2/24".to_owned(),
            gateway: Some("10.0.0.1".to_owned()),
            dns: vec!["10.0.0.53".to_owned()],
        },
    )
    .unwrap();
    let text = emit_hardware_nix_with_network(
        &core.hw,
        core.active_disk(),
        &plan_disk_partitions(&core.hw.disks[0], true, true),
        false,
        &core.network,
    );
    assert!(text.contains("10.0.0.2/24"));
    assert!(!text.contains("wifi-pass-secret"));
    assert!(!core.config_nix_buf.contains("wifi-pass-secret"));
    assert!(!format!("{:?}", core).contains("wifi-pass-secret"));
    assert!(!format!("{:?}", core.network).contains("wifi-pass-secret"));
    assert!(core.network.redacted_summary().iter().all(|line| !line.contains("wifi-pass-secret")));
    assert!(core.secrets_absent_from_nix());
    assert_eq!(core.staging_contract().stage_dir, core.stage_dir);
}

#[test]
fn package_source_choice_is_modeled_and_local_is_default() {
    let core = ready_core("source");
    assert!(matches!(core.package_source.source, PackageSource::LocalCatalog));
    let mut core = core;
    core.set_remote_package_source("https://pkg.example/index", None, None).unwrap();
    assert!(matches!(core.package_source.source, PackageSource::RemoteSignedIndex { .. }));
    assert!(core.package_source.index_path.is_none());
    core.set_package_source_local();
    assert!(matches!(core.package_source.source, PackageSource::LocalCatalog));
    assert!(core.package_source.pubkey_hex.is_none());
}

#[test]
fn probed_ether1_with_wireless_media_is_a_wireless_nic() {
    let mut hw = inventory();
    hw.nics.push(ProbedNic {
        name: "ether1".to_owned(),
        mac: "52:54:00:aa:bb:cc".to_owned(),
        link_up: true,
        wireless: true,
    });
    let core = WizardCore::new(hw, temp_stage("ether1-wifi"));
    let nic = core.enumerate_nics().iter().find(|nic| nic.name == "ether1").unwrap();
    assert_eq!(nic.kind, LinkKind::Wireless);
    assert!(nic.wifi.is_some());
}
