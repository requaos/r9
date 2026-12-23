use inst::widget::flow::{
    FieldId, FlowState, FrontendCatalog, FrontendCatalog as Catalog, PackageEntry,
    PackageProvenance, PackageSelection, PackageSource, ProbeState, ServiceEntry, StubNetworkProbe,
    WifiSecurity, apply_desktop_leaf, dependency_message,
};
use inst::widget::text::SecretString;
use inst::wizard::{GIB, HardwareInventory, ProbedDisk, ProbedNic, TopologyChoice, WizardCore};
use r9_nixcfg::r9_desktop_config::{
    GeometryValue, RawDesktopSettings, StartupWindow, validate_startup_windows,
};
use r9_nixcfg::schema::desktop_customization_leaves;

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        cpu_cores: 4,
        total_ram_mib: 8192,
        has_venus_gpu: true,
        has_draw: true,
        has_vmm: true,
        has_audio: true,
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        nics: vec![
            ProbedNic {
                name: "ether0".to_owned(),
                mac: "52:54:00:12:34:56".to_owned(),
                link_up: true,
            },
            ProbedNic {
                name: "wlan0".to_owned(),
                mac: "52:54:00:aa:bb:cc".to_owned(),
                link_up: true,
            },
        ],
    }
}

fn core(label: &str) -> WizardCore {
    let path = std::env::temp_dir().join(format!(
        "r9-inst-widget-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    WizardCore::new(inventory(), path)
}

fn test_catalog() -> Catalog {
    FrontendCatalog::new(
        vec![
            ServiceEntry::new("alpha", "services.alpha.enable", "Service A", &["progA"], &[]),
            ServiceEntry::new(
                "beta",
                "services.beta.enable",
                "Service B",
                &["progA", "progB"],
                &["srcB"],
            ),
            ServiceEntry::new("gamma", "services.gamma.enable", "Service C", &["progC"], &[]),
        ],
        vec![
            PackageEntry::new("progA", "Program A", false),
            PackageEntry::new("progB", "Program B", false),
            PackageEntry::new("progC", "Program C", false),
            PackageEntry::new("srcB", "Source B", true),
        ],
    )
}

#[test]
fn service_package_selection_tracks_provenance_and_warns_then_cascades() {
    let catalog = test_catalog();
    let mut selection = PackageSelection::default();
    selection.enable_service("alpha");
    selection.enable_service("beta");
    let rows = selection.package_rows(&catalog);
    let prog_a = rows.iter().find(|row| row.id == "progA").unwrap();
    assert!(prog_a.selected);
    assert_eq!(prog_a.provenance, Some(PackageProvenance::Inherited));
    assert_eq!(prog_a.required_by, vec!["alpha", "beta"]);
    let src_b = rows.iter().find(|row| row.id == "srcB").unwrap();
    assert_eq!(src_b.provenance, Some(PackageProvenance::Inherited));
    assert!(src_b.source_tree);

    // Explicit selection is additive and survives service deselection.
    selection.explicit_packages.insert("progB".to_owned());
    let rows = selection.package_rows(&catalog);
    let prog_b = rows.iter().find(|row| row.id == "progB").unwrap();
    assert_eq!(prog_b.provenance, Some(PackageProvenance::ExplicitAndInherited));
    selection.disable_service("beta");
    let rows = selection.package_rows(&catalog);
    let prog_b = rows.iter().find(|row| row.id == "progB").unwrap();
    assert!(prog_b.selected);
    assert_eq!(prog_b.provenance, Some(PackageProvenance::Explicit));
    let prog_a = rows.iter().find(|row| row.id == "progA").unwrap();
    assert!(prog_a.selected);
    assert_eq!(prog_a.provenance, Some(PackageProvenance::Inherited));

    // Re-enable beta; inherited source tree appears.  Deselecting it warns
    // naming every affected service and cascades on Continue.
    selection.enable_service("beta");
    let state = (selection, catalog);
    let (mut selection, catalog) = state;
    assert!(selection.effective_sources(&catalog).contains("srcB"));
    selection.disable_service("beta");
    assert!(selection.effective_sources(&catalog).contains("srcB") == false);
    selection.enable_service("beta");
    selection.disable_service("beta");
    // Build a fresh FlowState for dialog/cascade behavior via its selection.
    let mut core = core("cascade");
    let mut flow = FlowState::new(&mut core);
    flow.catalog = catalog.clone();
    flow.selection = PackageSelection::default();
    flow.selection.enable_service("alpha");
    flow.selection.enable_service("beta");
    flow.selection.explicit_packages.insert("progB".to_owned());
    let outcome = flow.request_package_toggle("progA");
    assert!(outcome.is_none());
    let dialog = flow.dialog.clone().expect("dependency dialog");
    assert_eq!(
        dialog.message,
        "Deselecting this program also deselects services alpha and beta. Continue?"
    );
    assert_eq!(dialog.affected_services, vec!["alpha", "beta"]);
    assert!(flow.selection.is_service_enabled("alpha"));
    // Cancel preserves everything.
    flow.confirm_dialog(false);
    assert!(flow.selection.is_service_enabled("alpha"));
    assert!(flow.selection.is_service_enabled("beta"));
    // Continue removes the package and every dependent service.
    flow.request_package_toggle("progA");
    let outcome = flow.confirm_dialog(true).expect("cascade outcome");
    assert_eq!(outcome.removed_services, vec!["alpha", "beta"]);
    assert!(!flow.selection.is_service_enabled("alpha"));
    assert!(!flow.selection.is_service_enabled("beta"));
    assert!(!flow.selection.effective_packages(&catalog).contains("progA"));
    assert!(flow.selection.effective_packages(&catalog).contains("progB"));
    assert!(flow.selection.validate(&catalog).is_ok());
    // Re-selecting a service restores its closure while explicit progB stays.
    flow.toggle_service("alpha");
    let packages = flow.selection.effective_packages(&catalog);
    assert!(packages.contains("progA"));
    assert!(packages.contains("progB"));
    let rows = flow.selection.package_rows(&catalog);
    assert_eq!(
        rows.iter().find(|row| row.id == "progB").unwrap().provenance,
        Some(PackageProvenance::Explicit)
    );
}

#[test]
fn dependency_message_names_services_and_autostart() {
    let message = dependency_message(
        "progA",
        &["alpha".to_owned(), "beta".to_owned()],
        &["acme".to_owned()],
        false,
    );
    assert!(
        message.starts_with("Deselecting this program also deselects services alpha and beta.")
    );
    assert!(message.contains("auto-start apps acme"));
    assert!(message.ends_with("Continue?"));
}

#[test]
fn explicit_package_toggle_and_autostart_closure_cascade_windows() {
    let mut core = core("autostart");
    let mut flow = FlowState::new(&mut core);
    let acme =
        flow.catalog.autostart_apps().into_iter().find(|app| app.id == "acme").expect("acme app");
    // Desktop is enabled; selecting acme explicitly selects its required package.
    assert!(!flow.autostart_selected.contains("acme"));
    flow.toggle_autostart_app("acme");
    assert!(flow.selection.effective_packages(&flow.catalog).contains("acme"));
    assert!(
        flow.startup_windows
            .iter()
            .any(|window| window.command == acme.command && window.label.as_deref() == Some("acme"))
    );
    validate_startup_windows(&flow.startup_windows).expect("default geometry valid");
    // Selecting sam adds its required package and a deterministic window.
    flow.toggle_autostart_app("sam");
    assert!(flow.selection.effective_packages(&flow.catalog).contains("sam"));
    assert!(flow.startup_windows.iter().any(|window| window.command == "sam"));
    // Deselecting the package required by an auto-start app warns and removes it.
    let outcome = flow.request_package_toggle("sam");
    assert!(outcome.is_none());
    let dialog = flow.dialog.clone().expect("auto-start warning");
    assert!(dialog.message.contains("auto-start apps sam"), "{}", dialog.message);
    flow.confirm_dialog(true);
    assert!(!flow.autostart_selected.contains("sam"));
    assert!(!flow.startup_windows.iter().any(|window| window.command == "sam"));
    // Explicit unrequired package toggles directly.
    let outcome = flow.request_package_toggle("r9-git");
    assert!(outcome.is_some());
    assert!(flow.selection.effective_packages(&flow.catalog).contains("r9-git"));
    let outcome = flow.request_package_toggle("r9-git");
    assert!(outcome.is_some());
    assert!(!flow.selection.effective_packages(&flow.catalog).contains("r9-git"));
}

#[test]
fn autostart_save_windows_rejects_invalid_geometry_and_keeps_valid_ones() {
    let mut core = core("windows");
    let mut flow = FlowState::new(&mut core);
    flow.toggle_autostart_app("acme");
    flow.save_positions_windows(vec![StartupWindow {
        command: "acme".to_owned(),
        x: GeometryValue::Text("10%".to_owned()),
        y: GeometryValue::Text("20%".to_owned()),
        width: GeometryValue::Text("50%".to_owned()),
        height: GeometryValue::Text("40%".to_owned()),
        label: Some("acme".to_owned()),
        workspace: 2,
    }])
    .unwrap();
    assert_eq!(flow.startup_windows[0].workspace, 2);
    let invalid = flow.save_positions_windows(vec![StartupWindow {
        command: "acme".to_owned(),
        x: GeometryValue::Text("bogus".to_owned()),
        y: GeometryValue::Text("0%".to_owned()),
        width: GeometryValue::Text("50%".to_owned()),
        height: GeometryValue::Text("40%".to_owned()),
        label: Some("acme".to_owned()),
        workspace: 0,
    }]);
    assert!(invalid.is_err());
    assert_eq!(flow.startup_windows[0].workspace, 2);
}

#[test]
fn desktop_controls_are_generated_from_schema_and_validate_live_edits() {
    let mut core = core("desktop");
    let mut flow = FlowState::new(&mut core);
    let defaults = desktop_customization_leaves(&RawDesktopSettings::default());
    let rows = flow.desktop_controls();
    assert_eq!(
        rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
        defaults.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>()
    );
    assert!(rows.iter().any(|row| row.path == "theme.preset"));
    assert!(rows.iter().any(|row| row.path == "effects.dropShadow.radius"));
    assert!(rows.iter().any(|row| row.path == "shell.font.source"));

    // Bool toggle updates state/preview and changed leaf list.
    let shadow_index = rows.iter().position(|row| row.path == "effects.dropShadow.enable").unwrap();
    flow.activate_desktop_control(shadow_index, Some(&mut core)).unwrap();
    assert!(flow.desktop_raw.shadow_enable);
    let changes = flow.changed_desktop_leaves();
    assert!(
        changes
            .iter()
            .any(|change| change.path == "effects.dropShadow.enable" && change.new_value == "true")
    );
    assert!(core.config_nix_buf.contains("dropShadow"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);

    // Invalid scalar edit is rejected with an error and leaves the last valid
    // value in place.
    let before = flow.desktop_raw.clone();
    flow.begin_desktop_edit("effects.dropShadow.color");
    let error = flow.update_desktop_edit_text("not-a-color").unwrap_err();
    assert!(error.contains("effects.dropShadow.color"), "{error}");
    assert_eq!(flow.desktop_raw, before);
    flow.cancel_desktop_edit();

    // Valid scalar edit applies and validates.
    flow.begin_desktop_edit("effects.dropShadow.color");
    flow.update_desktop_edit_text("#112233").unwrap();
    flow.commit_desktop_edit().unwrap();
    assert_eq!(flow.desktop_raw.shadow_color, "#112233");
    let changes = flow.changed_desktop_leaves();
    assert!(
        changes.iter().any(
            |change| change.path == "effects.dropShadow.color" && change.new_value == "#112233"
        )
    );

    // Schema paths apply through the leaf setter.
    for (path, _) in &defaults {
        let mut raw = RawDesktopSettings::default();
        let value = match path.as_str() {
            p if p.starts_with("theme.colors.") => "#123456",
            "background.fit" => "contain",
            "theme.preset" => "dark",
            "shell.font.source" => "plan9",
            "shell.font.weight" => "bold",
            "shell.font.path" => "/lib/font/bit/fixed/unicode.7x13.font",
            "shell.font.fallbackPaths" => "/lib/font/a.ttf",
            "input.scroll.linesPerStep" => "page",
            p if p.starts_with("input.mouse.bindings") => "ctrl+right=button2",
            p if p.contains("enable") || p.ends_with("antialias") || p.ends_with("trueColor") => {
                "true"
            }
            p if p.starts_with("background.") || p.ends_with("color") || p.ends_with("image") => "",
            _ => "1",
        };
        apply_desktop_leaf(&mut raw, path, value)
            .unwrap_or_else(|err| panic!("path {path}: {err}"));
    }
    // Reset clears all changes.
    flow.reset_desktop(&mut core);
    assert!(flow.changed_desktop_leaves().is_empty());
}

#[test]
fn secrets_are_masked_and_never_enter_nix_status_or_summary() {
    let mut core = core("secrets");
    let mut flow = FlowState::new(&mut core);
    flow.username = "alice".to_owned();
    flow.password = SecretString::new("hunter2-secret!");
    flow.password_confirm = SecretString::new("hunter2-secret!");
    flow.wifi_ssid = "office".to_owned();
    flow.wifi_security = WifiSecurity::Wpa2;
    flow.wifi_password = SecretString::new("wifi-secret-psk");
    flow.revalidate_fields();
    assert!(flow.validate_field(FieldId::Password).is_none());
    assert!(flow.validate_field(FieldId::WifiPassword).is_none());
    assert_eq!(
        flow.field_visible(FieldId::Password),
        "*".repeat("hunter2-secret!".chars().count())
    );
    assert_eq!(
        flow.field_visible(FieldId::WifiPassword),
        "*".repeat("wifi-secret-psk".chars().count())
    );
    let secret = "hunter2-secret!";
    let wifi_secret = "wifi-secret-psk";
    assert!(!format!("{:?}", flow.password).contains(secret));
    assert!(!format!("{}", flow.password).contains(secret));
    action_sync(&mut flow, &mut core);
    let summary = flow.summary_lines(&core).join("\n");
    for haystack in [
        summary.as_str(),
        core.config_nix_buf.as_str(),
        core.hardware_nix_buf.as_str(),
        flow.check_connectivity_status_text().as_str(),
    ] {
        assert!(!haystack.contains(secret), "leaked password in {haystack}");
        assert!(!haystack.contains(wifi_secret), "leaked wifi secret in {haystack}");
    }
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(!flow.password.masked().contains(secret));
}

fn action_sync(flow: &mut FlowState, core: &mut WizardCore) {
    flow.sync_core(core);
}

#[test]
fn network_fields_validate_live_and_wifi_scan_probe_is_injectable() {
    let mut core = core("network");
    let mut flow = FlowState::new(&mut core);
    assert_eq!(flow.nics.len(), 2);
    assert!(!flow.nics[0].wireless);
    assert!(flow.nics[1].wireless);
    flow.selected_nic = 0;
    flow.nics[0].static_mode = true;
    flow.nics[0].address = "not-an-ip".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::StaticAddress).is_some());
    flow.nics[0].address = "192.168.1.20/24".to_owned();
    flow.nics[0].gateway = "192.168.1.1".to_owned();
    flow.nics[0].dns = "1.1.1.1, 9.9.9.9".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::StaticAddress).is_none());
    assert!(flow.field_error(FieldId::StaticGateway).is_none());
    assert!(flow.field_error(FieldId::StaticDns).is_none());

    flow.wifi_ssid = "cafe".to_owned();
    flow.wifi_security = WifiSecurity::Wpa2;
    flow.wifi_password = SecretString::new("short");
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::WifiPassword).is_some());
    flow.wifi_password = SecretString::new("long-enough-psk");
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::WifiPassword).is_none());

    flow.package_source = PackageSource::Remote;
    flow.remote_index = "https://user:pass@packages.example/index".to_owned();
    flow.revalidate_fields();
    let error = flow.field_error(FieldId::RemoteIndex).unwrap();
    assert!(error.contains("credentials"), "{error}");
    flow.remote_index = "https://packages.example/index".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::RemoteIndex).is_none());

    let mut probe = StubNetworkProbe {
        wifi: vec![inst::widget::flow::WifiNetwork {
            ssid: "cafe".to_owned(),
            security: WifiSecurity::Wpa2,
            signal: 80,
        }],
        connectivity: Some(inst::widget::flow::ConnectivityStatus {
            address: ProbeState::Ok,
            gateway: ProbeState::Ok,
            dns: ProbeState::Ok,
            package_source: ProbeState::Ok,
            detail: "ok".to_owned(),
        }),
        message: String::new(),
    };
    let scan: Vec<_> = inst::widget::flow::NetworkProbe::scan_wifi(&mut probe);
    assert_eq!(scan[0].ssid, "cafe");
    let snapshot = inst::widget::flow::NetworkSnapshot {
        nics: flow.nics.clone(),
        wifi_ssid: flow.wifi_ssid.clone(),
        wifi_security: flow.wifi_security.clone(),
        remote_index: flow.remote_index.clone(),
    };
    let connectivity = inst::widget::flow::NetworkProbe::check_connectivity(&mut probe, &snapshot);
    assert_eq!(connectivity.address, ProbeState::Ok);
}

#[test]
fn topology_and_identity_validation_updates_core_and_preserves_secrets() {
    let mut core = core("identity");
    let mut flow = FlowState::new(&mut core);
    assert_eq!(flow.sysname, "desk");
    flow.sysname = "Bad_Host".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::Sysname).is_some());
    flow.sysname = "node01".to_owned();
    flow.revalidate_fields();
    flow.sync_core(&mut core);
    assert_eq!(core.sysname, "node01");
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    flow.apply_topology(&mut core, TopologyChoice::JoinExistingDomain);
    assert_eq!(core.topology, TopologyChoice::JoinExistingDomain);
    assert!(flow.join_bundle_path.is_empty());
    flow.join_method = r9_nixcfg::schema::EnrollmentMethod::OfflineBundle;
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::BundlePath).is_some());
    flow.join_bundle_path = "/tmp/approved.r9join".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::BundlePath).is_none());
    flow.join_bundle_path = "r9enroll://v1/abc".to_owned();
    flow.revalidate_fields();
    assert!(flow.field_error(FieldId::BundlePath).is_none());
}
