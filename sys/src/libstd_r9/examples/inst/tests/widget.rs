use r9_nixcfg::pkgs;
use r9_nixcfg::r9_desktop_config::{
    GeometryValue, RawDesktopSettings, StartupWindow, validate_startup_windows,
};
use r9_nixcfg::schema::desktop_customization_leaves;

use inst::catalog;
use inst::model::{
    ConnectivityStatus, NetworkIntegration, PackageSource, PlacementGeometry, StartupPlacement,
    WifiScanEntry, WifiSecurity,
};
use inst::widget::editor::{
    default_positions_factory, EditorApp, EditorKey,
};
use inst::widget::flow::{
    apply_desktop_leaf, FieldId, FlowState, FrontendCatalog, Page, PackageProvenance,
    StubNetworkIntegration, placement_from_startup_window, startup_window_from_placement,
};
use inst::widget::text::{SecretString, SecretUiExt};
use inst::wizard::{GIB, HardwareInventory, ProbedDisk, ProbedNic, TopologyChoice, WizardCore};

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
                wireless: false,
            },
            ProbedNic {
                name: "wlan0".to_owned(),
                mac: "52:54:00:aa:bb:cc".to_owned(),
                link_up: true,
                wireless: true,
            },
        ],
    }
}

fn new_core(label: &str) -> WizardCore {
    let path = std::env::temp_dir().join(format!(
        "r9-inst-widget-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    WizardCore::new(inventory(), path)
}

#[test]
fn frontend_catalog_is_an_adapter_over_the_shared_authoritative_records() {
    let catalog_view = FrontendCatalog::shared("x86_64");
    assert_eq!(catalog_view.services.len(), catalog::contributors().len());
    for (service, record) in catalog_view.services.iter().zip(catalog::contributors()) {
        assert_eq!(service.id, record.id);
        assert_eq!(service.option_path, record.nix_option);
        assert_eq!(service.name, record.display_name);
        assert_eq!(service.description, record.description);
        assert_eq!(
            service.arches,
            record.arches.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>()
        );
        assert_eq!(
            service.required_packages,
            record
                .required_packages
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            service.required_sources,
            record
                .required_source_trees
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(service.conditional_sources.len(), record.conditional_source_trees.len());
        assert_eq!(service.launch_assets.len(), record.launch_assets.len());
        assert_eq!(service.initrd_packages.len(), record.initrd_packages.len());
    }
    assert_eq!(catalog_view.packages.len(), pkgs::CATALOG.len());
    let apps = catalog_view.autostart_apps();
    assert_eq!(apps.len(), pkgs::AUTO_START_APPS.len());
    assert_eq!(apps[0].id, pkgs::AUTO_START_APPS[0].id);
    assert_eq!(apps[0].command, pkgs::AUTO_START_APPS[0].command);
    assert_eq_record("desktop", "services.desktop.enable");
    assert_eq!(catalog_view.service("desktop").unwrap().id, "desktop");
    assert!(catalog_view.service("desktop").unwrap().launch_assets.iter().any(|a| !a.is_empty()));
    assert_eq!(catalog_view.service("app.acme").unwrap().kind, pkgs::ContributorKind::AutoStart);
    let package = catalog_view.package("cpusrv").unwrap();
    assert!(!package.source_tree);
    assert_eq!(package.layer, "system");
    assert_eq!(package.binary_crate.as_deref(), Some("cpusrv"));
    let source = catalog_view.package("r9-fonts").unwrap();
    assert!(source.source_tree);
    assert_eq!(source.layer, "source");

    // Reverse lookups and binary mapping delegate to the shared catalog.
    assert!(catalog_view.contributors_requiring_package("cpusrv").iter().any(|c| c.id == "cpu"));
    assert!(catalog_view.contributors_requiring_source_tree("r9-fonts").iter().any(|c| c.id == "desktop"));
    assert_eq!(catalog_view.package_for_bin("/bin/cpusrv").map(|p| p.name), Some("cpusrv"));
    assert!(catalog_view.contributors_requiring_binary("/bin/rio").iter().any(|c| c.id == "desktop"));
    let closure = catalog_view.closure_for_services(&["desktop"]);
    assert!(closure.packages.contains(&"rio".to_owned()));
    assert!(closure.source_trees.contains(&"r9-fonts".to_owned()));
    assert!(!catalog_view.selected_auto_start(&["app.acme"]).is_empty());
}

fn assert_eq_record(service: &str, option: &str) {
    let catalog_view = FrontendCatalog::shared("x86_64");
    assert_eq!(catalog_view.service(service).unwrap().option_path, option);
}

#[test]
fn core_is_source_of_truth_for_identity_user_and_secrets() {
    let mut core = new_core("identity");
    let mut flow = FlowState::new(&core);
    assert_eq!(flow.sysname, "desk");
    assert_eq!(flow.username, "glenda");

    // Hostname edits update core directly and validate live.
    flow.set_field_any(&mut core, FieldId::Sysname, "node01");
    assert_eq!(core.sysname, "node01");
    assert_eq!(flow.sysname, "node01");
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    flow.set_field_any(&mut core, FieldId::Sysname, "BAD_HOST");
    assert!(flow.field_error(FieldId::Sysname).is_some());
    assert_eq!(core.sysname, "BAD_HOST");
    assert!(core.last_hostname_error.is_some());
    flow.set_field_any(&mut core, FieldId::Sysname, "node01");

    // Domain + join endpoint/bundle fields live in core.
    flow.set_field_any(&mut core, FieldId::Domain, "acme.r9");
    assert_eq!(core.domain, "acme.r9");
    flow.apply_topology(&mut core, TopologyChoice::JoinExistingDomain);
    assert_eq!(core.topology, TopologyChoice::JoinExistingDomain);
    assert_eq!(flow.sysname, "node01");
    flow.set_field_any(&mut core, FieldId::Endpoint, "tcp!authority!9999");
    assert_eq!(core.join_endpoints, vec!["tcp!authority!9999".to_owned()]);
    flow.cycle_join_method(&mut core);
    assert_eq!(core.join_method, r9_nixcfg::schema::EnrollmentMethod::OfflineBundle);
    flow.set_field_any(&mut core, FieldId::BundlePath, "/tmp/approved.r9join");
    assert_eq_join_bundle(&core);
    flow.set_field_any(&mut core, FieldId::BundlePath, "r9enroll://abc");
    assert_eq!(core.join_bundle_path.as_deref(), Some("r9enroll://abc"));
    flow.set_field_any(&mut core, FieldId::BundlePath, "r9enroll://v1/abc");
    assert!(flow.field_error(FieldId::BundlePath).is_some());
    flow.set_field_any(&mut core, FieldId::BundlePath, "/tmp/approved.r9join");
    assert_eq_join_bundle(&core);
    flow.set_field_any(&mut core, FieldId::BundlePath, "not-a-path");
    assert!(flow.field_error(FieldId::BundlePath).is_some());
    flow.apply_topology(&mut core, TopologyChoice::StandaloneFullNode);

    // First user metadata lands in core; passwords stay only in core.secrets.
    flow.set_field_any(&mut core, FieldId::Username, "alice");
    assert_eq!(core.first_user.username, "alice");
    assert_eq!(core.first_user.home, "/usr/alice");
    flow.set_field_any(&mut core, FieldId::Uid, "1001");
    assert_eq!(core.first_user.uid, "1001");
    flow.set_field_any(&mut core, FieldId::Uid, "0");
    assert!(flow.field_error(FieldId::Uid).is_some());
    flow.set_field_any(&mut core, FieldId::Uid, "1001");

    flow.set_field_any(&mut core, FieldId::Password, "console-pass-1");
    assert!(!core.user_password_set());
    flow.set_field_any(&mut core, FieldId::PasswordConfirm, "console-pass-1");
    assert!(core.user_password_set());
    assert_eq!(core.secrets.user_password().unwrap().expose_secret(), "console-pass-1");
    assert_eq!(flow.field_visible(FieldId::Password), "*".repeat("console-pass-1".len()));
    assert!(!format!("{:?}", flow.password).contains("console-pass-1"));
    assert!(!flow.password.masked().contains("console-pass-1"));
    // Mismatch clears the committed secret in core.
    flow.set_field_any(&mut core, FieldId::PasswordConfirm, "different-pass");
    assert!(!core.user_password_set());
    assert!(flow.field_error(FieldId::PasswordConfirm).is_some());
    flow.set_field_any(&mut core, FieldId::PasswordConfirm, "console-pass-1");
    assert!(core.user_password_set());

    assert!(core.config_nix_buf.contains("alice"));
    assert!(!core.config_nix_buf.contains("console-pass-1"));
    assert!(core.secrets_absent_from_nix());
    let summary = flow.summary_lines(&core).join("\n");
    assert!(!summary.contains("console-pass-1"));
    assert!(summary.contains("secrets absent from Nix: true"));
    assert!(summary.contains("first user: alice (UID 1001)"));
}

fn assert_eq_join_bundle(core: &WizardCore) {
    assert_eq!(core.join_bundle_path.as_deref(), Some("/tmp/approved.r9join"));
}

#[test]
fn shared_catalog_service_and_package_selection_cascade_through_core() {
    let mut core = new_core("catalog");
    let mut flow = FlowState::new(&core);
    let cpusrv_warning = core.package_dependency_warning("cpusrv");
    assert!(cpusrv_warning.is_some());
    let rows = flow.service_rows();
    let cpu = rows.iter().find(|row| row.id == "cpu").expect("cpu contributor");
    assert!(cpu.selected);
    let package_rows = flow.package_rows();
    let cpusrv = package_rows.iter().find(|row| row.id == "cpusrv").unwrap();
    assert!(cpusrv.selected);
    assert_eq!(cpusrv.provenance, Some(PackageProvenance::Inherited));
    assert!(cpusrv.required_by.iter().any(|name| name == "cpu"));
    assert!(flow.package_rows().iter().any(|row| row.id == "r9-fonts" && row.source_tree));

    // Explicit package selection/removal goes through core with provenance.
    let outcome = flow.request_package_toggle(&mut core, "games").unwrap();
    assert!(outcome.is_some());
    assert!(core.explicit_system_packages.contains("games"));
    let row = flow.package_rows().iter().find(|row| row.id == "games").unwrap();
    assert_eq!(row.provenance, Some(PackageProvenance::Explicit));
    flow.request_package_toggle(&mut core, "games").unwrap();
    assert!(!core.explicit_system_packages.contains("games"));

    // Deselecting a required program warns and waits for confirmation.
    let warning = flow.request_package_toggle(&mut core, "cpusrv").unwrap();
    assert!(warning.is_none());
    let dialog = flow.dialog.as_ref().expect("dependency warning");
    assert!(dialog.message.starts_with("Deselecting this program also deselects services "));
    assert!(dialog.message.ends_with("Continue?"));
    assert_eq!(dialog.package, "cpusrv");
    // Cancel leaves core untouched.
    flow.confirm_dialog(&mut core, false).unwrap();
    assert!(core.contributor_enabled("cpu"));
    assert!(flow.dialog.is_none());
    // Continue cascades through core.
    flow.request_package_toggle(&mut core, "cpusrv").unwrap();
    let outcome = flow.confirm_dialog(&mut core, true).unwrap().expect("cascade outcome");
    assert_eq!(outcome.package_id, "cpusrv");
    assert!(outcome.removed_services.iter().any(|id| id == "cpu"));
    assert!(!core.contributor_enabled("cpu"));
    assert!(!core.effective_system_packages().contains("cpusrv"));
    assert!(core.validate_layer1_contributor_closure().is_ok());
    // Re-selecting restores the closure.
    flow.toggle_service(&mut core, "cpu").unwrap();
    assert!(core.contributor_enabled("cpu"));
    assert!(core.effective_system_packages().contains("cpusrv"));

    // Source-tree cascade removes dependent desktop contributor.
    let warning = flow.request_package_toggle(&mut core, "r9-fonts").unwrap();
    assert!(warning.is_none());
    let dialog = flow.dialog.as_ref().expect("source tree warning");
    assert!(dialog.message.contains("Deselecting this source tree"));
    assert!(dialog.affected_services.iter().any(|id| id == "desktop"));
    let outcome = flow.confirm_dialog(&mut core, true).unwrap().expect("source cascade");
    assert!(outcome.removed_services.contains(&"desktop".to_owned()));
    assert!(!core.contributor_enabled("desktop"));
    assert!(core.validate_layer1_contributor_closure().is_ok());
}

#[test]
fn desktop_controls_update_core_validate_and_review_exact_changes() {
    let mut core = new_core("desktop");
    let mut flow = FlowState::new(&core);
    let defaults = desktop_customization_leaves(&RawDesktopSettings::default());
    let rows = flow.desktop_controls();
    assert_eq!(
        rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
        defaults.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>()
    );
    let shadow = rows
        .iter()
        .position(|row| row.path == "effects.dropShadow.enable")
        .unwrap();
    flow.activate_desktop_control(&mut core, shadow).unwrap();
    assert!(core.desktop.settings.effects.drop_shadow.enable);
    assert!(core.config_nix_buf.contains("dropShadow"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    let changed = flow.changed_desktop_leaves();
    assert!(changed.iter().any(|change| {
        change.path == "effects.dropShadow.enable" && change.new_value == "true"
    }));

    // Invalid scalar edits error without corrupting core; valid edits update core.
    let before = core.desktop.settings.clone();
    flow.begin_desktop_edit("effects.dropShadow.color");
    let error = flow.update_desktop_edit_text(&mut core, "not-a-color").unwrap_err();
    assert!(error.contains("effects.dropShadow.color"), "{error}");
    assert_eq!(core.desktop.settings, before);
    flow.cancel_desktop_edit();
    flow.begin_desktop_edit("effects.dropShadow.color");
    flow.update_desktop_edit_text(&mut core, "#112233").unwrap();
    flow.commit_desktop_edit(&mut core).unwrap();
    assert_eq!(core.desktop.settings.effects.drop_shadow.color.raw, "#112233");
    let review = core.desktop_changes();
    assert!(
        review.iter().any(|change| {
            change.option_path == "services.desktop.effects.dropShadow.color"
                && change.value == "\"#112233\""
        }),
        "{review:?}"
    );
    let summary = flow.summary_lines(&core).join("\n");
    assert!(summary.contains("services.desktop.effects.dropShadow.color = \"#112233\" (default \"#000000\")"));

    // Schema leaf setter accepts every generated path.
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
            "ornaments.defaultTheme" => "moss",
            "ornaments.pillarLedges" => "screen-bottom",
            "ornaments.pillarFade" => "smooth-alpha",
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

    // Rio behavior controls update core and reset restores defaults.
    flow.activate_rio_control(&mut core, 2).unwrap();
    assert!(core.contributor_enabled("desktop-bar"));
    flow.activate_rio_control(&mut core, 0).unwrap();
    assert!(!core.desktop.vdbar_enable);
    flow.reset_desktop(&mut core);
    assert!(core.desktop.vdbar_enable);
    assert!(!core.contributor_enabled("desktop-bar"));
    assert_eq!(core.desktop.settings.effects.drop_shadow.color.raw, "#000000");
    assert!(!core.desktop.settings.effects.drop_shadow.enable);
}

#[test]
fn network_g_integration_wifi_masking_and_package_source_core_state() {
    let mut core = new_core("network");
    let mut flow = FlowState::new(&core);
    assert_eq!(flow.nics.len(), 2);
    assert!(!flow.nics[0].wireless);
    assert!(flow.nics[1].wireless);
    assert_eq!(flow.wireless_nic_name().as_deref(), Some("wlan0"));
    assert_eq!(flow.route_precedence_label(), "wired-first");

    flow.toggle_nic_ipv6(&mut core, 0);
    assert!(!core.network.nic("ether0").unwrap().ipv6_slaac);
    flow.toggle_nic_static(&mut core, 0);
    assert!(flow.nics[0].static_mode);
    assert!(flow.field_error(FieldId::StaticAddress).is_some());
    flow.set_field_any(&mut core, FieldId::StaticAddress, "192.168.1.20/24");
    flow.set_field_any(&mut core, FieldId::StaticGateway, "192.168.1.1");
    flow.set_field_any(&mut core, FieldId::StaticDns, "1.1.1.1, 9.9.9.9");
    assert!(flow.field_error(FieldId::StaticAddress).is_none());
    assert!(matches!(
        &core.network.nic("ether0").unwrap().ipv4,
        inst::model::Ipv4Mode::Static { address, .. } if address == "192.168.1.20/24"
    ));
    flow.toggle_nic_dhcp(&mut core, 0);
    assert!(matches!(
        &core.network.nic("ether0").unwrap().ipv4,
        inst::model::Ipv4Mode::Dhcp
    ));

    // Wi-Fi scan/select/password through core + G WifiSettings validation.
    let entry = WifiScanEntry {
        ssid: "cafe".to_owned(),
        security: WifiSecurity::Wpa2Psk,
        signal_dbm: -48,
        channel: 6,
    };
    let integration = StubNetworkIntegration {
        wifi: [(String::from("wlan0"), vec![entry.clone()])].into_iter().collect(),
        ..StubNetworkIntegration::default()
    };
    let mut integration: Box<dyn NetworkIntegration> = Box::new(integration);
    assert_eq!(
        flow.scan_wifi(&mut core, integration.as_mut()).unwrap(),
        "1 Wi-Fi network(s) found"
    );
    assert_eq!(flow.wifi_networks.len(), 1);
    assert_eq!(core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().scan_results.len(), 1);
    flow.select_wifi(&mut core, 0).unwrap();
    assert_eq!(flow.wifi_ssid, "cafe");
    assert_eq_wifi_core_ssid(&core);
    assert!(flow.field_error(FieldId::WifiPassword).is_some());
    flow.set_field_any(&mut core, FieldId::WifiPassword, "long-enough-psk");
    assert!(flow.field_error(FieldId::WifiPassword).is_none());
    assert_eq!(flow.field_visible(FieldId::WifiPassword), "*".repeat("long-enough-psk".len()));
    assert!(core.secrets.wifi_password("wlan0").is_some());
    assert!(!flow.wifi_password.masked().contains("long-enough-psk"));
    assert!(core.secrets_absent_from_nix());
    assert!(!core.config_nix_buf.contains("long-enough-psk"));
    assert!(!format!("{:?}", core.network).contains("long-enough-psk"));
    let summary = flow.summary_lines(&core).join("\n");
    assert!(summary.contains("wifi=cafe"), "{summary}");
    assert!(!summary.contains("long-enough-psk"));
    assert!(summary.contains("password=<redacted>"), "{summary}");
    // Cycle Wi-Fi security through B/G variants.
    flow.cycle_wifi_security(&mut core);
    assert_eq!(flow.wifi_security, WifiSecurity::Wpa3Sae);
    assert_eq!(core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().security, WifiSecurity::Wpa3Sae);

    // Connectivity probe writes core state and uses B/G status formatting.
    let mut integration: Box<dyn NetworkIntegration> = Box::new(StubNetworkIntegration {
        connectivity: Some(ConnectivityStatus {
            address_assigned: true,
            gateway_reachable: true,
            dns_resolved: true,
            package_source_reachable: true,
        }),
        ..StubNetworkIntegration::default()
    });
    let text = flow.check_connectivity(&mut core, integration.as_mut()).unwrap();
    assert!(text.contains("address=ok"));
    assert!(text.contains("route wired-first"));
    assert!(core.network.connectivity.all_ok());
    assert!(flow.connectivity.all_ok());

    // Package source uses B PackageSourceState endpoint/path/pubkey fields.
    flow.cycle_package_source(&mut core).unwrap();
    assert!(flow.package_source_is_remote());
    assert!(matches!(core.package_source.source, PackageSource::RemoteSignedIndex { .. }));
    flow.set_field_any(&mut core, FieldId::RemoteIndex, "https://user:pass@example/index");
    assert!(flow.field_error(FieldId::RemoteIndex).is_some());
    flow.set_field_any(&mut core, FieldId::RemoteIndex, "https://packages.example/index");
    flow.set_field_any(&mut core, FieldId::RemoteIndexPath, "/index/r9pkgs.idx");
    let pubkey = "ab".repeat(32);
    flow.set_field_any(&mut core, FieldId::RemotePubkey, &pubkey);
    assert!(flow.field_error(FieldId::RemoteIndex).is_none());
    assert!(flow.field_error(FieldId::RemotePubkey).is_none());
    assert_eq!(
        core.package_source.source,
        PackageSource::RemoteSignedIndex { endpoint: "https://packages.example/index".to_owned() }
    );
    assert_eq!(core.package_source.index_path.as_deref(), Some("/index/r9pkgs.idx"));
    assert_eq!(core.package_source.pubkey_hex.as_deref(), Some(pubkey.as_str()));
    flow.set_field_any(&mut core, FieldId::RemotePubkey, "short");
    assert!(flow.field_error(FieldId::RemotePubkey).is_some());
    flow.cycle_package_source(&mut core).unwrap();
    assert_eq!(core.package_source.source, PackageSource::LocalCatalog);
}

fn assert_eq_wifi_core_ssid(core: &WizardCore) {
    assert_eq!(core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().ssid, "cafe");
}

#[test]
fn autostart_placements_roundtrip_and_real_layout_editor_edits_save_cancel() {
    let mut core = new_core("positions");
    let mut flow = FlowState::new(&core);
    flow.toggle_autostart_app(&mut core, "app.acme").unwrap();
    assert!(core.auto_start_enabled("app.acme"));
    let placements = core.placements();
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].app_id.as_deref(), Some("app.acme"));
    assert_eq!(placements[0].label.as_deref(), Some("Acme"));
    assert!(matches!(placements[0].geometry, PlacementGeometry::Normalized { .. }));
    assert!(flow.startup_windows.iter().any(|window| window.command == "acme"));
    validate_startup_windows(&flow.startup_windows).unwrap();

    // Placement <-> StartupWindow conversion is lossless for normalized
    // percentages, labels, workspaces; pixels are optional.
    let windows = core.startup_windows();
    let editor_apps: Vec<EditorApp> = flow.editor_apps();
    let roundtrip = placement_from_startup_window(&windows[0], &editor_apps, 7).unwrap();
    assert_eq!(roundtrip.app_id.as_deref(), Some("app.acme"));
    assert_eq!(roundtrip.label, windows[0].label);
    assert_eq!(roundtrip.workspace, windows[0].workspace);
    assert_eq!(roundtrip.z_order, 7);
    let back = startup_window_from_placement(&roundtrip).unwrap();
    assert_eq!(back.command, windows[0].command);
    assert_eq!(back.x, windows[0].x);
    assert_eq!(back.workspace, windows[0].workspace);
    let pixel = StartupWindow {
        command: "acme".to_owned(),
        x: GeometryValue::Px(100),
        y: GeometryValue::Px(120),
        width: GeometryValue::Px(640),
        height: GeometryValue::Px(480),
        label: Some("Acme".to_owned()),
        workspace: 3,
    };
    let pixel_placement = placement_from_startup_window(&pixel, &editor_apps, 1).unwrap();
    assert_eq!(
        pixel_placement.geometry,
        PlacementGeometry::Pixels { x: 100, y: 120, width: 640, height: 480 }
    );
    assert_eq!(pixel_placement.workspace, 3);
    assert_eq!(startup_window_from_placement(&pixel_placement).unwrap().label.as_deref(), Some("Acme"));

    // Default factory wraps D2 LayoutEditor: seed, move by keyboard, cycle
    // resolution, pointer drag and save normalized multi-resolution geometry.
    let factory = default_positions_factory();
    let mut editor = factory(editor_apps.clone(), windows.clone());
    let canvas = editor.canvas();
    assert_eq!(canvas.width, 1920);
    assert_eq!(canvas.height, 1080);
    assert_eq!(canvas.geometry_mode, "normalized");
    assert_eq!(canvas.windows.len(), 1);
    assert_eq!(canvas.windows[0].command, "acme");
    let before = canvas.windows[0].clone();
    let moved = editor.handle_key(EditorKey::Right);
    assert!(moved.changed);
    assert_ne!(editor.canvas().windows[0].x, before.x);
    let resized = editor.handle_key(EditorKey::CycleResolution);
    assert!(resized.changed);
    assert_ne!(editor.canvas().resolution, canvas.resolution);
    let after_resolution = editor.canvas();
    assert!(after_resolution.width > 0 && after_resolution.height > 0);
    let mut editor2 = factory(editor_apps.clone(), windows.clone());
    let canvas2 = editor2.canvas();
    let start = canvas2.windows[0].clone();
    let _down = editor2.pointer_down(start.x + start.width / 2, start.y + start.height / 2);
    let moved = editor2.pointer_move(start.x + start.width / 2 + 40, start.y + start.height / 2 + 20);
    assert!(moved.changed);
    let _ = editor2.pointer_up(start.x + start.width / 2 + 40, start.y + start.height / 2 + 20);
    let moved_window = editor2.canvas().windows[0].clone();
    assert!(moved_window.x >= start.x);
    assert!(moved_window.y >= start.y);
    let placements = editor2.startup_placements().unwrap().expect("placements");
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].app_id.as_deref(), Some("app.acme"));
    assert!(matches!(placements[0].geometry, PlacementGeometry::Normalized { .. }));
    flow.save_positions_placements(&mut core, placements).unwrap();
    let saved = core.placement_for_app("app.acme").expect("saved placement");
    assert!(matches!(saved.geometry, PlacementGeometry::Normalized { .. }));
    assert!(core.validate_layer1_contributor_closure().is_ok());

    // Pixels mode toggles and validates schema geometry.
    let mut editor3 = factory(editor_apps, windows);
    let toggled = editor3.handle_key(EditorKey::ToggleGeometryMode);
    assert!(toggled.changed);
    assert_eq!(editor3.canvas().geometry_mode, "pixels");
    let windows_pixels = editor3.startup_windows();
    assert!(matches!(windows_pixels[0].x, GeometryValue::Px(_)));
    validate_startup_windows(&windows_pixels).unwrap();
    assert!(editor3.validate().is_ok());

    // Deselecting the auto-start app removes its placement from core.
    flow.toggle_autostart_app(&mut core, "app.acme").unwrap();
    assert!(!core.auto_start_enabled("app.acme"));
    assert!(core.placements().is_empty());
    assert!(flow.startup_windows.is_empty());
}

#[test]
fn layout_editor_preserves_multiple_apps_labels_workspaces_and_multires_percentages() {
    let mut core = new_core("multi-layout");
    let mut flow = FlowState::new(&core);
    flow.toggle_autostart_app(&mut core, "app.acme").unwrap();
    flow.toggle_autostart_app(&mut core, "app.clock").unwrap();
    let acme = StartupPlacement::normalized(
        Some("app.acme".to_owned()),
        "acme",
        Some("Custom Acme".to_owned()),
        4,
        12,
        18,
        33,
        44,
    );
    let mut clock = StartupPlacement::normalized(
        Some("app.clock".to_owned()),
        "clock",
        Some("Clock".to_owned()),
        2,
        55,
        10,
        25,
        30,
    );
    clock.set_z_order(1);
    let mut acme = acme;
    acme.set_z_order(0);
    core.set_startup_placements(vec![acme.clone(), clock.clone()]).unwrap();
    flow.refresh_from_core(&core);
    let factory = default_positions_factory();
    let mut editor = factory(flow.editor_apps(), core.startup_windows());
    let canvas = editor.canvas();
    assert_eq!(canvas.windows.len(), 2);
    // Cycle through all supported preview resolutions: normalized percentages
    // and workspaces/labels must survive.
    for _ in 0..inst::layout_editor::RESOLUTION_PRESETS.len() {
        let _ = editor.handle_key(EditorKey::CycleResolution);
    }
    let saved = editor.startup_placements().unwrap().expect("placements");
    assert_eq!(saved.len(), 2);
    let saved_acme = saved.iter().find(|p| p.app_id.as_deref() == Some("app.acme")).unwrap();
    assert_eq!(saved_acme.label.as_deref(), Some("Custom Acme"));
    assert_eq!(saved_acme.workspace, 4);
    assert_eq!(
        saved_acme.geometry,
        PlacementGeometry::Normalized { x_pct: 12, y_pct: 18, width_pct: 33, height_pct: 44 }
    );
    let saved_clock = saved.iter().find(|p| p.app_id.as_deref() == Some("app.clock")).unwrap();
    assert_eq!(saved_clock.workspace, 2);
    assert_eq!(
        saved_clock.geometry,
        PlacementGeometry::Normalized { x_pct: 55, y_pct: 10, width_pct: 25, height_pct: 30 }
    );
    assert_eq!(saved[0].app_id, acme.app_id);
    assert_eq!(saved[1].app_id, clock.app_id);
}

#[test]
fn destructive_confirmation_updates_core_authorization_and_prepare_commit_validates() {
    let mut core = new_core("reset");
    core.mark_reentry();
    let mut flow = FlowState::new(&core);
    assert!(flow.reentry);
    assert!(core.reset_phrase_required());
    assert!(!core.factory_reset_authorized());

    // Checkbox alone is insufficient on re-entry.
    flow.toggle_reset_ack(&mut core);
    assert!(core.reset_ack_checkbox);
    assert!(!core.reset_confirmation_satisfied());
    assert!(!core.factory_reset_authorized());
    flow.set_field_any(&mut core, FieldId::ErasePhrase, "erase");
    assert!(flow.field_error(FieldId::ErasePhrase).is_some());
    flow.set_field_any(&mut core, FieldId::ErasePhrase, "ERASE");
    assert!(flow.field_error(FieldId::ErasePhrase).is_none());
    assert!(core.reset_confirmation_satisfied());
    assert!(core.factory_reset_authorized());

    // Missing user password still blocks prepare_commit through core readiness.
    let error = flow.prepare_commit(&mut core).unwrap_err();
    assert!(error.contains("password"), "{error}");
    flow.set_field_any(&mut core, FieldId::Username, "alice");
    flow.set_field_any(&mut core, FieldId::Password, "correct-horse-battery");
    flow.set_field_any(&mut core, FieldId::PasswordConfirm, "correct-horse-battery");
    flow.prepare_commit(&mut core).unwrap();
    assert!(core.factory_reset_authorized());
    assert!(core.secret_safety_check().is_ok());
    assert!(!core.config_nix_buf.contains("correct-horse-battery"));

    // Revoking/clearing core resets authorization.
    core.revoke_reset_authorization();
    flow.refresh_from_core(&core);
    assert!(!flow.confirm_checkbox);
    assert!(!core.factory_reset_authorized());
    let error = flow.prepare_commit(&mut core).unwrap_err();
    assert!(error.contains("checkbox"), "{error}");

    // Fresh install requires checkbox but not ERASE phrase.
    let mut fresh = new_core("fresh");
    let mut fresh_flow = FlowState::new(&fresh);
    fresh_flow.set_field_any(&mut fresh, FieldId::Password, "correct-horse-battery");
    fresh_flow.set_field_any(&mut fresh, FieldId::PasswordConfirm, "correct-horse-battery");
    fresh_flow.toggle_reset_ack(&mut fresh);
    assert!(fresh.reset_confirmation_satisfied());
    fresh_flow.prepare_commit(&mut fresh).unwrap();
    assert!(fresh.factory_reset_authorized());
}

#[test]
fn welcome_and_browse_do_not_mutate_core_until_edits() {
    let core = new_core("welcome");
    let before_config = core.config_nix_buf.clone();
    let before_hardware = core.hardware_nix_buf.clone();
    let before_sysname = core.sysname.clone();
    let _flow = FlowState::new(&core);
    assert_eq!(Page::ALL.len(), 9);
    assert!(inst::widget::flow::welcome_lines(&core).iter().any(|line| line.contains("No mutation")));
    assert_eq!(core.config_nix_buf, before_config);
    assert_eq!(core.hardware_nix_buf, before_hardware);
    assert_eq!(core.sysname, before_sysname);
}

#[test]
fn secret_string_reuses_shared_type_and_masks() {
    let mut secret = SecretString::new("hunter2!");
    assert_eq!(secret.masked(), "********");
    assert!(!format!("{secret:?}").contains("hunter2"));
    assert_eq!(secret.expose_secret(), "hunter2!");
    secret.insert_char(0, 'X');
    assert_eq!(secret.expose_secret(), "Xhunter2!");
}
