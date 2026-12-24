use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use inst::catalog;
use inst::model::{Ipv4Mode, WifiSecurity};
use r9_nixcfg::r9_desktop_config::FontSource;
use inst::wizard::{
    GIB, HardwareInventory, ProbedDisk, ProbedNic, RESET_CONFIRM_PHRASE, TopologyChoice,
    WizardCore, WizardStep,
};
use r9_nixcfg::pkgs;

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
        "r9-inst-model-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn ready_core(label: &str) -> WizardCore {
    let mut core = WizardCore::new(inventory(), temp_stage(label));
    core.set_first_user_password("new-secret-pass", "new-secret-pass").unwrap();
    core
}

fn contributor_ids(records: Vec<&pkgs::ContributorRecord>) -> BTreeSet<&'static str> {
    records.into_iter().map(|record| record.id).collect()
}

#[test]
fn nine_steps_are_frozen_and_navigate_in_order() {
    use WizardStep::*;
    assert_eq!(
        WizardStep::ALL,
        [Welcome, Identity, UserNetwork, Desktop, Services, Packages, AutoStart, Review, Commit]
    );
    assert_eq!(WizardStep::ALL.len(), 9);
    for index in 0..WizardStep::ALL.len() - 1 {
        assert_eq!(WizardStep::ALL[index].next(), WizardStep::ALL[index + 1]);
        assert_eq!(WizardStep::ALL[index + 1].prev(), WizardStep::ALL[index]);
        assert!(WizardStep::ALL[index].title().starts_with(&format!("{}.", index + 1)));
    }
    assert_eq!(Commit.next(), Commit);
    assert_eq!(Welcome.prev(), Welcome);
    for index in 0..WizardStep::ALL.len() {
        assert!(WizardStep::ALL[index].title().contains(". "));
    }
    let mut core = ready_core("steps");
    assert_eq!(core.step, Welcome);
    assert!(core.title().contains("step 1/9"));
    for index in 1..9 {
        core.go_next();
        assert_eq!(core.step, WizardStep::ALL[index]);
    }
    core.go_next();
    assert_eq!(core.step, Commit);
    core.go_prev();
    assert_eq!(core.step, Review);
}

#[test]
fn reverse_index_maps_packages_binaries_and_source_trees() {
    let beacon = contributor_ids(catalog::contributors_requiring_package("beacon"));
    for id in [
        "mesh-authority",
        "venti",
        "fossil",
        "cpu",
        "gpu",
        "desktop-export-rio",
        "audio-export",
    ] {
        assert!(beacon.contains(id), "beacon missing contributor {id}: {beacon:?}");
    }
    assert_eq!(
        contributor_ids(catalog::contributors_requiring_package("discover")),
        BTreeSet::from(["mesh-discover"])
    );
    for (package, expected) in [
        ("dmz-web", "dmz-web"),
        ("dmz-enroll", "dmz-enroll"),
        ("dmz-edge", "dmz-edge"),
        ("domd", "mesh-authority"),
    ] {
        let records = contributor_ids(catalog::contributors_requiring_package(package));
        assert!(records.contains(expected), "{package} not indexed to {expected}: {records:?}");
    }
    let bins = catalog::catalog_unit_reconciliation_errors();
    assert!(bins.is_empty(), "{bins:?}");

    let fonts = contributor_ids(catalog::contributors_requiring_source_tree("r9-fonts"));
    assert!(fonts.contains("desktop"));
    let nerd = contributor_ids(catalog::contributors_requiring_source_tree("r9-nerd-fonts"));
    assert!(nerd.contains("desktop-font-ttf"));
    assert!(nerd.contains("programs-starship"));
    let wallpapers = contributor_ids(catalog::contributors_requiring_source_tree("r9-wallpapers"));
    assert!(wallpapers.contains("desktop-wallpaper"));
    let desktop = catalog::lookup_contributor("desktop").unwrap();
    assert!(desktop.launch_assets.contains(&"/lib/wallpaper"));
    let fossil = catalog::lookup_contributor("fossil").unwrap();
    assert!(fossil.initrd_packages.contains(&"fossilsrv"));

    for bin in [
        "/bin/discover",
        "/bin/beacon",
        "/bin/dmz-web",
        "/bin/dmz-enroll",
        "/bin/dmz-edge",
        "/bin/domd",
        "/bin/starship",
    ] {
        let package = pkgs::package_for_bin(bin)
            .unwrap_or_else(|| panic!("{bin} has no providing package"));
        assert!(pkgs::has_package(package.name));
        assert!(
            !catalog::contributors_requiring_binary(bin).is_empty(),
            "{bin} has no contributor requirement"
        );
    }
}

#[test]
fn discovery_dmz_beacons_launch_assets_and_initrd_are_reconciled() {
    let mut core = ready_core("relations");
    assert!(core.contributor_enabled("mesh-discover"));
    assert!(core.effective_system_packages().contains("discover"));
    let config = core.config_nix_buf.clone();
    assert!(!config.contains("system.autoUpgrade.enable = true"));
    // Default discovery omits its config block, but evaluation auto-wires the package.
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.environment.system_packages.contains(&"discover".to_owned()));

    core.set_contributor_enabled("mesh-discover", false).unwrap();
    assert!(!core.effective_system_packages().contains("discover"));
    assert!(core.config_nix_buf.contains("mesh.discover"));
    assert!(core.config_nix_buf.contains("enable = false"));

    // DMZ binaries map to catalog packages and evaluate.
    core.set_contributor_enabled("dmz-web", true).unwrap();
    assert!(core.effective_system_packages().contains("dmz-web"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.services.dmz.web_enable);
    assert!(evaluated.spec.environment.system_packages.contains(&"dmz-web".to_owned()));
    core.validate_layer4_builtin().unwrap();

    // Shared beacon package is inherited while any beacon contributor is enabled.
    assert!(core.effective_system_packages().contains("beacon"));
    let before = core.effective_system_packages();
    core.set_contributor_enabled("venti", false).unwrap();
    assert!(core.effective_system_packages().contains("beacon"));
    core.set_contributor_enabled("fossil", false).unwrap();
    assert!(core.effective_system_packages().contains("beacon"));
    let _ = before;

    // Wallpaper is a launch asset with its own inherited source tree.
    core.set_desktop_wallpaper(Some("/lib/wallpaper/shore.png".to_owned()), "contain").unwrap();
    assert!(core.effective_source_trees().contains("r9-wallpapers"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(
        evaluated
            .spec
            .environment
            .source_trees
            .contains(&"r9-wallpapers".to_owned()),
        "{:?}",
        evaluated.spec.environment.source_trees
    );

    // Raw initrd entries boot and local-Fossil fossilsrv are retained deliberately.
    let initrd = core.effective_initrd_packages();
    assert!(initrd.contains(&"boot".to_owned()));
    assert!(initrd.contains(&"fossilsrv".to_owned()));
    core.set_contributor_enabled("fossil", true).unwrap();
    core.set_contributor_enabled("venti", true).unwrap();
    let closure = core.package_closure();
    assert!(closure.initrd.contains(&"boot".to_owned()));
    assert!(closure.initrd.contains(&"fossilsrv".to_owned()));
}

#[test]
fn explicit_packages_and_sources_survive_service_changes_and_reselect_restores() {
    let mut core = ready_core("provenance");
    assert!(core.contributor_enabled("desktop"));
    core.select_package("gfx05").unwrap();
    core.select_source_tree("r9-src").unwrap();
    assert!(core.explicit_system_packages.contains("gfx05"));
    assert!(core.explicit_source_trees.contains("r9-src"));

    let row = core.package_rows().into_iter().find(|row| row.name == "gfx05").unwrap();
    assert!(row.selected && row.explicit && !row.inherited);
    let rio_row = core.package_rows().into_iter().find(|row| row.name == "rio").unwrap();
    assert!(rio_row.selected && !rio_row.explicit && rio_row.inherited);

    core.set_contributor_enabled("desktop", false).unwrap();
    assert!(core.effective_system_packages().contains("gfx05"));
    assert!(!core.effective_system_packages().contains("rio"));
    assert!(!core.effective_source_trees().contains("r9-fonts"));
    assert!(core.effective_source_trees().contains("r9-src"));
    // Dynamic defaults followed desktop off.
    assert!(!core.contributor_enabled("audio"));
    assert!(!core.contributor_enabled("webfs"));
    // Explicit gfx05 still emitted in Nix after desktop is gone.
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.environment.system_packages.contains(&"gfx05".to_owned()));
    assert!(!evaluated.spec.environment.system_packages.contains(&"rio".to_owned()));
    assert!(evaluated.spec.environment.source_trees.contains(&"r9-src".to_owned()));

    core.set_contributor_enabled("desktop", true).unwrap();
    assert!(core.effective_system_packages().contains("rio"));
    assert!(core.explicit_system_packages.contains("gfx05"));
    let row = core.package_rows().into_iter().find(|row| row.name == "gfx05").unwrap();
    assert!(row.selected && row.explicit && !row.inherited);
    let rio_row = core.package_rows().into_iter().find(|row| row.name == "rio").unwrap();
    assert!(rio_row.selected && !rio_row.explicit && rio_row.inherited);
    core.validate_layer1_contributor_closure().unwrap();
}

#[test]
fn dependent_program_warning_names_every_service_and_cascades() {
    let mut core = ready_core("cascade");
    core.set_contributor_enabled("desktop-bar", true).unwrap();
    // bar is required by both desktop and desktop-bar.
    let warning = core.deselect_package("bar").unwrap_err();
    assert_eq!(warning.package, "bar");
    assert_eq!(
        warning.affected_services,
        vec!["desktop".to_owned(), "desktop-bar".to_owned()]
    );
    assert_eq!(
        warning.message,
        "Deselecting this program also deselects services desktop and desktop-bar. Continue?"
    );
    assert!(core.effective_system_packages().contains("bar"));
    assert!(core.contributor_enabled("desktop"));
    assert!(core.contributor_enabled("desktop-bar"));

    let outcome = core.confirm_package_deselection("bar").unwrap();
    assert_eq!(outcome.deselected_services, vec!["desktop".to_owned(), "desktop-bar".to_owned()]);
    assert!(!core.contributor_enabled("desktop"));
    assert!(!core.contributor_enabled("desktop-bar"));
    assert!(!core.effective_system_packages().contains("bar"));
    core.validate_layer1_contributor_closure().unwrap();
    for contributor in catalog::contributors_requiring_package("bar") {
        assert!(!core.contributor_enabled(contributor.id), "{} retained", contributor.id);
    }
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(!evaluated.spec.services.desktop.enable);

    // Single-service cascade message.
    core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
    let warning = core.deselect_package("cpusrv").unwrap_err();
    assert_eq!(warning.affected_services, vec!["cpu".to_owned()]);
    assert_eq!(
        warning.message,
        "Deselecting this program also deselects services cpu. Continue?"
    );
    core.confirm_package_deselection("cpusrv").unwrap();
    assert!(!core.contributor_enabled("cpu"));
    // Migration packages survive CPU disabled (independent flag).
    assert!(core.contributor_enabled("cpu-migration"));
    assert!(core.effective_system_packages().contains("migd"));
    assert!(core.effective_system_packages().contains("migctl"));
    core.validate_layer1_contributor_closure().unwrap();
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(!evaluated.spec.services.cpu.enable);
    assert!(evaluated.spec.services.cpu.migration_enable);
    assert!(evaluated.spec.environment.system_packages.contains(&"migd".to_owned()));
}

#[test]
fn package_removal_warns_and_removes_auto_start_entries() {
    let mut core = ready_core("autostart-cascade");
    core.select_auto_start_app("app.acme").unwrap();
    assert!(core.auto_start_enabled("app.acme"));
    assert_eq!(core.startup_windows().len(), 1);

    let warning = core.deselect_package("acme").unwrap_err();
    assert!(warning.affected_services.contains(&"desktop".to_owned()));
    assert!(warning.affected_auto_start.contains(&"app.acme".to_owned()));
    assert!(warning.message.contains("Deselecting this program also deselects services desktop"));
    assert!(warning.message.contains("app.acme"));
    let outcome = core.confirm_package_deselection("acme").unwrap();
    assert!(outcome.removed_auto_start.contains(&"app.acme".to_owned()));
    assert!(!core.auto_start_enabled("app.acme"));
    assert!(core.startup_windows().is_empty());
    assert!(!core.effective_system_packages().contains("acme"));
    core.validate_layer1_contributor_closure().unwrap();
}

#[test]
fn followed_contributors_do_not_enable_without_their_hardware() {
    let mut hw = inventory();
    hw.arch = "aarch64".to_owned();
    hw.has_venus_gpu = false;
    hw.has_audio = false;
    let mut core = WizardCore::new(hw, temp_stage("no-audio"));
    core.set_first_user_password("pw", "pw").unwrap();
    core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
    assert!(core.contributor_enabled("desktop"));
    assert!(!core.contributor_enabled("audio"));
    assert!(!core.contributor_enabled("audio-mux"));
    assert!(!core.contributor_enabled("audio-export"));
    let warnings = core.role_warnings();
    assert!(!warnings.iter().any(|warning| warning.contains("audio")), "{warnings:?}");
}

#[test]
fn dynamic_defaults_and_migration_independence_reevaluate() {
    let mut core = WizardCore::new(inventory(), temp_stage("dynamic"));
    core.set_first_user_password("pw", "pw").unwrap();
    core.apply_topology_preset(TopologyChoice::CompanySeedDa);
    assert!(!core.contributor_enabled("desktop"));
    assert!(!core.contributor_enabled("audio"));
    assert!(!core.contributor_enabled("desktop-plumber"));
    assert!(!core.contributor_enabled("webfs"));

    core.set_contributor_enabled("desktop", true).unwrap();
    assert!(core.contributor_enabled("desktop"));
    assert!(core.contributor_enabled("audio"));
    assert!(core.contributor_enabled("audio-mux"));
    assert!(core.contributor_enabled("desktop-plumber"));
    assert!(core.contributor_enabled("webfs"));

    // Explicit audio disable overrides dynamic default while desktop stays on.
    core.set_contributor_enabled("audio", false).unwrap();
    assert!(core.contributor_enabled("desktop"));
    assert!(!core.contributor_enabled("audio"));
    assert!(!core.contributor_enabled("audio-mux"));
    // Explicit plumber choice survives repeated evaluation.
    core.set_contributor_enabled("desktop-plumber", true).unwrap();
    core.set_contributor_enabled("webfs", true).unwrap();
    assert!(core.contributor_enabled("desktop-plumber"));
    assert!(core.contributor_enabled("webfs"));

    // Migration is independent: disabling CPU keeps migd/migctl packages.
    let mut core = ready_core("migration");
    assert!(core.contributor_enabled("cpu"));
    assert!(core.contributor_enabled("cpu-migration"));
    assert!(core.effective_system_packages().contains("migd"));
    core.set_contributor_enabled("cpu", false).unwrap();
    assert!(!core.contributor_enabled("cpu"));
    assert!(core.contributor_enabled("cpu-migration"));
    assert!(core.effective_system_packages().contains("migd"));
    assert!(core.effective_system_packages().contains("migctl"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.services.cpu.migration_enable);
    assert!(evaluated.spec.environment.system_packages.contains(&"migctl".to_owned()));
    core.set_contributor_enabled("cpu-migration", false).unwrap();
    assert!(!core.effective_system_packages().contains("migd"));
    assert!(!core.effective_system_packages().contains("migctl"));
}

#[test]
fn cross_role_constraints_stay_enforced_by_r9_nixcfg() {
    let mut core = ready_core("dmz-constraints");
    core.apply_topology_preset(TopologyChoice::JoinExistingDomain);
    core.confirm_join_groups(vec!["compute".to_owned()]).unwrap();
    core.set_join_sas(inst::wizard::SasFingerprint {
        hex_code: "0000-0000".to_owned(),
        word_code: "ACME-ARENA-ATLAS-BEACON".to_owned(),
    });
    assert!(core.confirm_join_sas("0000-0000"));
    assert!(core.validate_layer2_nixcfg().is_ok());
    assert!(!core.generates_ca());
    assert!(core.config_nix_buf.contains("mesh.join"));
    assert!(!core.config_nix_buf.contains("mesh.authority"));
    // Selecting a conflicting contributor through the public API is refused.
    assert!(core.set_contributor_enabled("dmz-enroll", true).is_err());
    // DMZ enroll on a joined node must fail schema evaluation when forced.
    let mut forced = ready_core("dmz-forced");
    forced.set_contributor_enabled("dmz-enroll", true).unwrap();
    forced.topology = TopologyChoice::JoinExistingDomain;
    forced.regenerate_or_patch_nix();
    let error = forced.validate_layer2_nixcfg().unwrap_err();
    assert!(
        error.contains("E_DMZ_REQUIRES_SUBORDINATE_MODE")
            || error.contains("requires mesh.authority.mode"),
        "{error}"
    );

    // Fossil without Venti is allowed with the discover target and warns.
    let mut core = ready_core("fossil-warning");
    core.set_contributor_enabled("venti", false).unwrap();
    assert!(core.contributor_enabled("fossil"));
    assert!(core.role_warnings().iter().any(|warning| warning.contains("services.fossil")));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert_eq!(evaluated.spec.services.fossil.venti_target, "discover");
}

#[test]
fn conditional_nerd_fonts_and_wallpaper_assets_follow_desktop_and_font_source() {
    let mut core = ready_core("fonts");
    assert!(core.effective_source_trees().contains("r9-fonts"));
    assert!(!core.effective_source_trees().contains("r9-nerd-fonts"));

    core.set_desktop_font(
        FontSource::Ttf,
        Some("/lib/font/ttf/JetBrainsMonoNerdFontMono-Regular.ttf".to_owned()),
        14,
        "normal",
        true,
        2,
        Vec::new(),
    )
    .unwrap();
    assert!(core.effective_source_trees().contains("r9-nerd-fonts"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.environment.source_trees.contains(&"r9-nerd-fonts".to_owned()));
    let changes = core.desktop_changes();
    assert!(changes.iter().any(|change| change.option_path == "services.desktop.shell.font.source"
        && change.value == "\"ttf\""));
    assert!(changes.iter().any(|change| change.option_path == "services.desktop.shell.font.path"));

    core.set_desktop_wallpaper(Some("/lib/wallpaper/shore.png".to_owned()), "cover").unwrap();
    assert!(core.effective_source_trees().contains("r9-wallpapers"));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert!(evaluated.spec.environment.source_trees.contains(&"r9-wallpapers".to_owned()));
    assert!(core.desktop_changes().iter().any(|change| change.option_path
        == "services.desktop.background.image"));

    // Starship only pulls Nerd Fonts when desktop is also enabled.
    let mut core = WizardCore::new(inventory(), temp_stage("starship-fonts"));
    core.set_first_user_password("pw", "pw").unwrap();
    core.apply_topology_preset(TopologyChoice::CompanySeedDa);
    core.set_contributor_enabled("programs-starship", true).unwrap();
    assert!(!core.contributor_enabled("desktop"));
    assert!(!core.effective_source_trees().contains("r9-nerd-fonts"));
    core.set_contributor_enabled("desktop", true).unwrap();
    assert!(core.effective_source_trees().contains("r9-nerd-fonts"));
}

#[test]
fn generation_unit_requirements_reconcile_with_compile_units() {
    assert!(catalog::catalog_unit_reconciliation_errors().is_empty());

    let source = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../r9-rebuild/src/generation.rs"),
    )
    .expect("read r9-rebuild generation.rs");
    let start = source.find("pub fn compile_units_with_packages").expect("compile_units_with_packages");
    let end = source[start..].find("/// A compiled bundle must have unique").unwrap() + start;
    let body = &source[start..end];
    let mut actual_bins = BTreeSet::new();
    let mut rest = body;
    while let Some(index) = rest.find("\"/bin/") {
        let after = &rest[index + 1..];
        let Some(end_quote) = after.find('"') else { break };
        let bin = &after[..end_quote];
        actual_bins.insert(bin.to_owned());
        rest = &after[end_quote..];
    }
    assert!(actual_bins.len() >= 20, "{actual_bins:?}");
    for bin in &actual_bins {
        assert!(pkgs::package_for_bin(bin).is_some(), "{bin} has no catalog package");
        assert!(
            !catalog::contributors_requiring_binary(bin).is_empty(),
            "{bin} has no catalog contributor"
        );
    }

    let mut core = ready_core("units");
    core.set_contributor_enabled("gpu-infer", true).unwrap();
    core.set_contributor_enabled("desktop-bar", true).unwrap();
    core.set_contributor_enabled("desktop-fbcons", true).unwrap();
    core.set_contributor_enabled("desktop-export-rio", true).unwrap();
    core.set_contributor_enabled("audio-export", true).unwrap();
    core.set_contributor_enabled("upas", true).unwrap();
    core.set_contributor_enabled("chat", true).unwrap();
    core.set_contributor_enabled("r9sl", true).unwrap();
    core.set_contributor_enabled("crlsync", true).unwrap();
    core.set_contributor_enabled("programs-starship", true).unwrap();
    core.set_contributor_enabled("cc-agent-always", true).unwrap();
    core.set_contributor_enabled("auto-upgrade", true).unwrap();
    core.set_contributor_enabled("dmz-web", true).unwrap();
    core.set_contributor_enabled("dmz-enroll", true).unwrap();
    core.set_contributor_enabled("dmz-edge", true).unwrap();
    let spec = core.build_draft_spec();
    let requirements = catalog::generation_unit_requirements(&spec);
    let ids: BTreeSet<&str> = requirements.iter().map(|req| req.unit_id).collect();
    for expected in [
        "domd", "exportfs.dom", "beacon.dom", "discover", "venti", "beacon.venti", "fossil",
        "beacon.fossil", "beacon.cpu", "migd", "beacon.mig", "beacon.gpu", "r9-infer", "rio",
        "beacon.rio", "plumber", "cpusrv", "bar", "fbcons", "beacon.audio", "audiomux", "webfs",
        "upas", "chat-rs", "r9sl", "enrollsrv", "crlsync", "r9-cc", "r9-cfg-agent",
        "starship", "dmz-web", "dmz-enroll", "dmz-edge",
    ] {
        assert!(ids.contains(expected), "missing unit {expected}: {ids:?}");
    }
    let closure = core.package_closure();
    catalog::validate_unit_requirements_against_closure(&spec, &closure).unwrap();
    let mut broken = closure.clone();
    broken.system.retain(|name| name != "beacon");
    let error = catalog::validate_unit_requirements_against_closure(&spec, &broken).unwrap_err();
    assert!(error.contains("beacon"), "{error}");
    core.validate_layer4_builtin().unwrap();
}

#[test]
fn network_state_tracks_wired_wireless_precedence_and_keeps_secrets_out_of_nix() {
    let mut hw = inventory();
    hw.nics.push(ProbedNic {
        name: "wlan0".to_owned(),
        mac: "52:54:00:aa:bb:cc".to_owned(),
        link_up: true,
        wireless: true,
    });
    let mut core = WizardCore::new(
        hw,
        temp_stage("network"),
    );
    core.set_first_user_password("pw", "pw").unwrap();
    core.refresh_nics_from_hardware();
    assert_eq!(core.enumerate_nics().len(), 2);
    assert_eq!(core.enumerate_nics()[0].ipv4, Ipv4Mode::Dhcp);
    assert_eq!(core.network.route_precedence, vec!["ether0", "wlan0"]);
    core.set_nic_ipv4(
        "ether0",
        Ipv4Mode::Static {
            address: "192.0.2.10/24".to_owned(),
            gateway: Some("192.0.2.1".to_owned()),
            dns: vec!["192.0.2.53".to_owned()],
        },
    )
    .unwrap();
    assert!(core.hardware_nix_buf.contains("192.0.2.10/24"));
    assert!(core.hardware_nix_buf.contains("192.0.2.53"));
    core.set_wifi_credentials("wlan0", "TestNet", WifiSecurity::Wpa2Psk, Some("wifi-secret-value"))
        .unwrap();
    assert!(core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().selected);
    assert!(!core.config_nix_buf.contains("wifi-secret-value"));
    assert!(!core.hardware_nix_buf.contains("wifi-secret-value"));
    assert!(!format!("{:?}", core).contains("wifi-secret-value"));
    assert!(core.secrets_absent_from_nix());
    assert!(core.validate_layer2_nixcfg().is_ok());
    core.set_route_precedence(&["wlan0".to_owned(), "ether0".to_owned()]).unwrap();
    assert!(core.network.move_nic_higher("ether0"));
    assert_eq!(core.network.route_precedence, vec!["ether0", "wlan0"]);
    assert!(core.secrets_absent_from_nix());
}

#[test]
fn reentry_warning_confirmation_and_password_freshness() {
    let mut core = ready_core("reentry");
    assert!(core.user_password_set());
    assert!(!core.reentry);
    assert!(core.confirm_destructive_reset(true, "").is_ok());
    assert!(core.factory_reset_authorized());

    // Existing password is cleared on gen-0000 re-entry.
    core.mark_reentry();
    assert!(core.reentry);
    assert!(!core.user_password_set());
    assert!(!core.factory_reset_authorized());
    assert!(core.reset_warning_text().contains("ERASE"));
    assert!(core.reset_phrase_required());
    assert!(!core.confirm_destructive_reset(false, "").is_ok());
    assert!(!core.confirm_destructive_reset(true, "erase").is_ok());
    assert!(core.confirm_destructive_reset(true, RESET_CONFIRM_PHRASE).is_ok());
    assert!(core.factory_reset_authorized());
    // New password must be set explicitly; old password is not retained.
    core.set_first_user_password("brand-new-pass", "brand-new-pass").unwrap();
    assert!(core.user_password_set());
    assert_ne!(core.secrets.user_password().unwrap().expose_secret(), "new-secret-pass");
    assert!(!format!("{:?}", core).contains("brand-new-pass"));
    assert!(!core.config_nix_buf.contains("brand-new-pass"));
    assert!(!core.config_nix_buf.contains("new-secret-pass"));
}

#[test]
fn package_index_pubkey_and_source_state_emit_and_evaluate() {
    let mut core = ready_core("pkg-index");
    let pubkey = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
    core.set_package_index_pubkey(Some(pubkey)).unwrap();
    assert!(core.config_nix_buf.contains(&format!("system.pkgIndexPubkey = \"{pubkey}\";")));
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert_eq!(evaluated.spec.pkg_index_pubkey.as_deref(), Some(pubkey));
    assert!(evaluated.spec.to_canonical_json().contains(&format!("\"pkgIndexPubkey\":\"{pubkey}\"")));
    assert_eq!(core.package_closure().pkg_index_pubkey.as_deref(), Some(pubkey));
    assert_eq!(
        core.staging_contract().closure.pkg_index_pubkey.as_deref(),
        Some(pubkey)
    );
    core.set_remote_package_source(
        "https://packages.example/r9",
        Some("/cfg/r9/pkgs.idx"),
        Some(pubkey),
    )
    .unwrap();
    let evaluated = core.validate_layer2_nixcfg().unwrap();
    assert_eq!(evaluated.spec.pkg_index.as_deref(), Some("/cfg/r9/pkgs.idx"));
    assert!(core.config_nix_buf.contains("system.pkgIndex = \"/cfg/r9/pkgs.idx\";"));
    assert!(core.set_package_index_pubkey(Some("not-hex")).is_err());
    assert!(core
        .set_remote_package_source("https://user:pass@example/r9", None, None)
        .is_err());
}
