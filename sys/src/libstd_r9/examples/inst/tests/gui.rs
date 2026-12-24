use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use inst::gui::{ButtonId, CheckboxId, ChoiceId, Control, GuiAction, HitTarget, InstGui, ListId};
use inst::model::{
    ConnectivityStatus, PackageSource, PlacementGeometry, WifiScanEntry,
    WifiSecurity,
};
use inst::widget::editor::{
    EditorApp, EditorCanvasView, EditorKey, EditorResult, EditorWindowView, PositionsEditor,
};
use inst::widget::flow::{
    FieldId, Page, StubNetworkIntegration,
};
use inst::widget::theme::{
    MAX_INNER_BORDER_WIDTH, MAX_PANEL_RADIUS, Theme as InstTheme,
};
use inst::wizard::{
    GIB, HardwareInventory, ProbedDisk, ProbedNic, TopologyChoice, WizardCore, RESET_CONFIRM_PHRASE,
};
use r9_draw::Point;
use r9_draw::input::{BUTTON_1, MouseEvent};
use r9_gpui::event::{EventLoop, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
use r9_gpui::keymap::Modifiers;
use r9_gpui::{KeyDownEvent, Keystroke, MouseButton};
use r9_nixcfg::r9_desktop_config::{
    self, FontSource, GeometryValue, Preset, StartupWindow,
};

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

fn stage(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "r9-inst-gui-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ))
}

fn new_core(label: &str) -> WizardCore {
    WizardCore::new(inventory(), stage(label))
}

fn key(name: &str) -> KeyDownEvent {
    KeyDownEvent { keystroke: Keystroke::new(name), text: None, is_held: false }
}

fn text_key(ch: &str) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke::new(ch.to_ascii_lowercase()),
        text: Some(ch.to_owned()),
        is_held: false,
    }
}

fn click_target(view: &mut InstGui<'_>, target: HitTarget) -> GuiAction {
    let rect = view.hit_rect(&target).unwrap_or_else(|| panic!("missing target {target:?}"));
    let x = (rect.min.x + rect.max.x) / 2;
    let y = (rect.min.y + rect.max.y) / 2;
    view.handle_click(x, y)
}

fn mouse_down_target(
    view: &mut InstGui<'_>,
    target: &HitTarget,
    button: MouseButton,
    click_count: usize,
) -> GuiAction {
    let rect = view.hit_rect(target).unwrap_or_else(|| panic!("missing target {target:?}"));
    let x = (rect.min.x + rect.max.x) / 2;
    let y = (rect.min.y + rect.max.y) / 2;
    view.handle_mouse_down(&MouseDownEvent {
        button,
        position: r9_gpui::Point::new(r9_gpui::px(x as f32), r9_gpui::px(y as f32)),
        modifiers: Modifiers::default(),
        click_count,
        first_mouse: false,
    })
}

fn navigate(view: &mut InstGui<'_>, page: Page) {
    click_target(view, HitTarget::Step(page.index()));
    assert_eq!(view.page(), page);
}

fn fill_valid_user(view: &mut InstGui<'_>) {
    view.set_field(FieldId::Username, "alice");
    view.set_field(FieldId::Uid, "1001");
    view.set_field(FieldId::Password, "correct-horse-battery");
    view.set_field(FieldId::PasswordConfirm, "correct-horse-battery");
    assert!(view.core().user_password_set());
}

#[test]
fn gui_renders_real_text_widgets_across_all_nine_steps_from_shared_catalog() {
    let mut core = new_core("nine");
    let mut view = InstGui::new(&mut core, 1180, 760);
    assert_eq!(Page::ALL.len(), 9);
    assert_eq!(view.page(), Page::Welcome);
    let mut total_sprites = 0usize;
    for page in Page::ALL {
        navigate(&mut view, page);
        let scene = view.build_scene();
        let sprites = scene
            .primitives()
            .iter()
            .filter(|primitive| {
                matches!(primitive, r9_gpui::scene::ScenePrimitive::MonochromeSprite(_))
            })
            .count();
        assert!(sprites > 20, "page {page:?} has too few real text sprites: {sprites}");
        total_sprites += sprites;
        let painted = view.painted_text();
        assert!(
            painted.contains(page.short_title()) || painted.contains(page.title()),
            "{page:?}: {painted}"
        );
        let expected: &[&str] = match page {
            Page::Welcome => &["first-boot provisioning", "No mutation", "Begin setup"],
            Page::Identity => &["hostname", "domain topology", "unlock policy"],
            Page::UserNetwork => &["password", "Wi-Fi", "DHCPv4", "Scan Wi-Fi"],
            Page::Desktop => &["theme preset", "palette desktop", "rio desktop"],
            Page::Services => &["service catalog", "x86_64/aarch64", "Desktop", "CPU server"],
            Page::Packages => &["package source", "r9pkgs", "required by"],
            Page::AutoStart => &["auto-start programs", "Positions", "command acme"],
            Page::Review => &["configuration.nix", "hardware.nix", "storage:", "gen-0001"],
            Page::Commit => &["DESTRUCTIVE APPLY", "validation:", "authorization"],
        };
        for needle in expected {
            assert!(painted.contains(needle), "page {page:?} missing {needle:?} in:\n{painted}");
        }
        assert!(view.painter_atlas_tiles() > 0, "page {page:?} rendered no glyph tiles");
    }
    assert!(total_sprites > 400);
    assert!(view.status().is_none());
}

#[test]
fn gui_edits_fields_with_cursor_backspace_live_validation_and_focus_traversal() {
    let mut core = new_core("fields");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Identity);
    assert!(view.focus_control(&Control::Field(FieldId::Sysname)));
    view.handle_key(&key("end"));
    view.handle_key(&text_key("_"));
    assert_eq!(view.state().sysname, "desk_");
    assert!(view.state().field_error(FieldId::Sysname).is_some());
    assert_eq!(view.core().sysname, "desk_", "core is the source of truth");
    assert!(view.core().last_hostname_error.is_some());
    assert!(view.status().unwrap_or_default().contains("hostname"));
    view.handle_key(&key("backspace"));
    assert_eq!(view.core().sysname, "desk");
    assert!(view.state().field_error(FieldId::Sysname).is_none());
    for _ in 0..4 {
        view.handle_key(&key("backspace"));
    }
    assert_eq!(view.state().sysname, "");
    assert!(view.core().hostname_error().is_some());
    for ch in "node01".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().sysname, "node01");
    assert_eq!(view.core().sysname, "node01");
    assert_eq!(view.core().hostname_error(), None);
    view.build_scene();
    assert!(view.painted_text().contains("node01"));
    assert!(view.nix_preview().join("\n").contains("node01"));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);

    view.focus_control(&Control::Field(FieldId::Domain));
    view.handle_key(&key("end"));
    view.handle_key(&text_key("x"));
    assert_eq!(view.state().domain, "glenda.r9x");
    assert_eq!(view.core().domain, "glenda.r9x");
    view.handle_key(&key("left"));
    view.handle_key(&key("delete"));
    assert_eq!(view.state().domain, "glenda.r9");
    view.handle_key(&key("backspace"));
    assert_eq!(view.state().domain, "glenda.r");
    assert_eq!(view.core().domain, "glenda.r");
    view.set_field(FieldId::Domain, "glenda.r9");

    let before = view.focused_control();
    assert!(view.handle_key(&key("tab")) == GuiAction::Changed);
    let after = view.focused_control();
    assert_ne!(before, after);
    assert!(matches!(after, Some(Control::Choice(_)) | Some(Control::Field(_))));

    view.focus_control(&Control::Choice(ChoiceId::Topology));
    view.handle_key(&key("space"));
    assert_eq!(view.state().topology, TopologyChoice::CompanySeedDa);
    assert_eq!(view.core().topology, TopologyChoice::CompanySeedDa);
    view.handle_key(&key("space"));
    assert_eq!(view.state().topology, TopologyChoice::JoinExistingDomain);
    assert_eq!(view.core().topology, TopologyChoice::JoinExistingDomain);
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::Endpoint))).is_some());
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::BundlePath))).is_none());
    view.focus_control(&Control::Choice(ChoiceId::EnrollmentMethod));
    view.handle_key(&key("space"));
    assert_eq!(view.core().join_method, r9_nixcfg::schema::EnrollmentMethod::OfflineBundle);
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::BundlePath))).is_some());
}

#[test]
fn gui_masks_secrets_and_never_leaks_into_scene_status_core_or_preview() {
    let mut core = new_core("secret-gui");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::UserNetwork);
    assert!(view.focus_control(&Control::Field(FieldId::Password)));
    let password = "hunter2-ultra-secret";
    for ch in password.chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().field_visible(FieldId::Password), "*".repeat(password.len()));
    assert!(!view.core().user_password_set());
    view.focus_control(&Control::Field(FieldId::PasswordConfirm));
    for ch in password.chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert!(view.core().user_password_set());
    assert_eq!(
        view.core().secrets.user_password().unwrap().expose_secret(),
        password
    );
    let _ = view.handle_key(&key("backspace"));
    assert!(!view.core().user_password_set());
    view.handle_key(&text_key(&password.chars().last().unwrap().to_string()));
    assert!(view.core().user_password_set());

    let mut scene_text = String::new();
    for page in Page::ALL {
        navigate(&mut view, page);
        let _scene = view.build_scene();
        scene_text.push_str(&view.painted_text());
    }
    assert!(scene_text.contains(&"*".repeat(password.len())));
    assert!(!scene_text.contains(password), "secret appeared in painted scene text");
    assert!(!view.status().unwrap_or_default().contains(password));
    assert!(!view.nix_preview().join("\n").contains(password));
    assert!(!view.hardware_preview().join("\n").contains(password));
    assert!(!format!("{:?}", view.build_scene()).contains(password));
    assert!(!format!("{:?}", view.state().password).contains(password));
    assert!(!format!("{:?}", view.state().password_confirm).contains(password));
    assert!(!view.core().config_nix_buf.contains(password));
    assert!(view.core().secrets_absent_from_nix());
    assert!(!view.state().summary_lines(view.core()).join("\n").contains(password));
}

#[test]
fn gui_mouse_click_pointer_packet_wifi_and_connectivity_use_g_and_core_state() {
    let mut core = new_core("mouse");
    let mut view = InstGui::new(&mut core, 1180, 760);
    let integration = StubNetworkIntegration {
        wifi: [(
            String::from("wlan0"),
            vec![WifiScanEntry {
                ssid: "cafe".to_owned(),
                security: WifiSecurity::Wpa2Psk,
                signal_dbm: -44,
                channel: 6,
            }],
        )]
        .into_iter()
        .collect(),
        connectivity: Some(ConnectivityStatus {
            address_assigned: true,
            gateway_reachable: true,
            dns_resolved: true,
            package_source_reachable: true,
        }),
        ..StubNetworkIntegration::default()
    };
    view.set_network_integration(Box::new(integration));
    navigate(&mut view, Page::UserNetwork);
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::WifiScan)));
    assert_eq!(view.state().wifi_networks.len(), 1);
    assert_eq!(view.state().wifi_networks[0].ssid, "cafe");
    assert_eq_wlan_scan(view.core());
    assert!(view.status().unwrap_or_default().contains("1 Wi-Fi network"));
    assert!(view.focus_control(&Control::List(ListId::Wifi)));
    click_target(&mut view, HitTarget::ListRow(ListId::Wifi, 0));
    assert_eq!(view.state().selected_wifi, Some(0));
    assert_eq!(view.state().wifi_ssid, "cafe");
    assert_eq!(view.state().wifi_security, WifiSecurity::Wpa2Psk);
    assert_eq!(
        view.core().network.nic("wlan0").unwrap().wifi.as_ref().unwrap().ssid,
        "cafe"
    );
    // Type a PSK through the GUI; core/G validation and masking apply.
    view.focus_control(&Control::Field(FieldId::WifiPassword));
    for ch in "wifi-secret-psk".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().field_visible(FieldId::WifiPassword), "*".repeat("wifi-secret-psk".len()));
    assert!(view.core().secrets.wifi_password("wlan0").is_some());
    view.build_scene();
    assert!(!view.painted_text().contains("wifi-secret-psk"));
    assert!(!view.nix_preview().join("\n").contains("wifi-secret-psk"));
    assert!(!view.hardware_preview().join("\n").contains("wifi-secret-psk"));

    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::CheckConnectivity)));
    assert!(view.state().connectivity.all_ok());
    assert!(view.status().unwrap_or_default().contains("address=ok"));
    assert!(view.status().unwrap_or_default().contains("route wired-first"));
    view.build_scene();
    assert!(view.painted_text().contains("address=ok"));
    assert!(view.painted_text().contains("connected=ok") || view.painted_text().contains("all_ok") || view.painted_text().contains("address=ok"));

    // Raw /dev/mouse packet toggles DHCPv4 through EventLoop + hit testing.
    assert!(view.focus_control(&Control::Checkbox(CheckboxId::NicDhcp4)));
    let rect = view.hit_rect(&HitTarget::Control(Control::Checkbox(CheckboxId::NicDhcp4))).unwrap();
    let center = Point::new((rect.min.x + rect.max.x) / 2, (rect.min.y + rect.max.y) / 2);
    let mut input = EventLoop::new();
    assert!(view.state().nics[0].dhcp_v4);
    let down = MouseEvent { xy: center, buttons: BUTTON_1, msec: 100, resized: false };
    let actions = view.handle_mouse_packet(&mut input, down);
    assert!(actions.contains(&GuiAction::Changed));
    assert!(!view.state().nics[0].dhcp_v4);
    assert!(view.state().nics[0].static_mode);
    let up = MouseEvent { xy: center, buttons: 0, msec: 120, resized: false };
    let _ = view.handle_mouse_packet(&mut input, up);

    // Static mode toggles and live-validates.
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::NicStatic)));
    assert!(!view.state().nics[0].static_mode);
    assert!(matches!(
        view.core().network.nic("ether0").unwrap().ipv4,
        inst::model::Ipv4Mode::Dhcp
    ));
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::NicStatic)));
    assert!(view.state().nics[0].static_mode);
    assert!(view.state().field_error(FieldId::StaticAddress).is_some());
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::NicStatic)));
    assert!(!view.state().nics[0].static_mode);

    let step_rect = view.hit_rect(&HitTarget::Step(Page::Review.index())).unwrap();
    assert_eq!(
        view.hit_test(
            (step_rect.min.x + step_rect.max.x) / 2,
            (step_rect.min.y + step_rect.max.y) / 2
        ),
        Some(HitTarget::Step(Page::Review.index()))
    );
    click_target(&mut view, HitTarget::Step(Page::Review.index()));
    assert_eq!(view.page(), Page::Review);
}

fn assert_eq_wlan_scan(core: &WizardCore) {
    assert_eq!(
        core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().scan_results[0].ssid,
        "cafe"
    );
}

#[test]
fn gui_shared_catalog_dependency_dialog_cancel_and_cascade() {
    let mut core = new_core("deps");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Services);
    view.focus_control(&Control::List(ListId::Services));
    let desktop_index = view
        .state()
        .service_rows()
        .iter()
        .position(|row| row.id == "desktop")
        .expect("desktop contributor");
    view.set_cursor(desktop_index);
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("service catalog"));
    assert!(painted.contains("Desktop"));
    assert!(painted.contains("CPU server"));
    assert!(painted.contains("x86_64/aarch64"));
    assert!(painted.contains("Rio desktop session"));
    assert!(view.state().service_enabled("cpu"));

    navigate(&mut view, Page::Packages);
    view.focus_control(&Control::List(ListId::Packages));
    let rows = view.state().package_rows().to_vec();
    let cpusrv_index = rows.iter().position(|row| row.id == "cpusrv").expect("cpusrv package");
    assert!(rows.iter().any(|row| row.id == "r9-fonts" && row.source_tree));
    view.set_cursor(cpusrv_index);
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("required by: cpu"), "{painted}");
    assert!(painted.contains("inherited"), "{painted}");
    assert!(painted.contains("r9pkgs"), "{painted}");

    view.handle_key(&key("space"));
    let message = view.pending_dialog_message().expect("dialog").to_owned();
    assert!(message.starts_with("Deselecting this program also deselects services "), "{message}");
    assert!(message.ends_with("Continue?"), "{message}");
    assert!(view.core().last_dependency_warning.is_some());
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("Dependency warning"));
    assert!(painted.contains("Continue"));
    assert!(painted.contains("Cancel"));

    click_target(&mut view, HitTarget::DialogCancel);
    assert!(view.pending_dialog_message().is_none());
    assert!(view.state().service_enabled("cpu"));
    assert!(view.core().contributor_enabled("cpu"));
    assert!(view.core().effective_system_packages().contains("cpusrv"));
    assert!(!view.status().unwrap_or_default().contains("cascaded"));

    view.handle_key(&key("space"));
    assert!(view.pending_dialog_message().is_some());
    click_target(&mut view, HitTarget::DialogContinue);
    assert!(view.pending_dialog_message().is_none());
    assert!(!view.state().service_enabled("cpu"));
    assert!(!view.core().contributor_enabled("cpu"));
    assert!(!view.core().effective_system_packages().contains("cpusrv"));
    assert!(view.status().unwrap_or_default().contains("cpu"));
    assert!(view.core().validate_layer1_contributor_closure().is_ok());
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);
}

#[test]
fn gui_desktop_controls_update_core_review_exact_changes_and_reset() {
    let mut core = new_core("desktop-gui");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let shadow_index = view
        .state()
        .desktop_controls()
        .iter()
        .position(|control| control.path == "effects.dropShadow.enable")
        .unwrap();
    view.set_cursor(shadow_index);
    view.handle_key(&key("space"));
    assert!(view.core().desktop.settings.effects.drop_shadow.enable);
    assert!(view.core().config_nix_buf.contains("dropShadow"));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);
    assert!(view.state().changed_desktop_leaves().iter().any(|change| {
        change.path == "effects.dropShadow.enable" && change.new_value == "true"
    }));

    let color_index = view
        .state()
        .desktop_controls()
        .iter()
        .position(|control| control.path == "effects.dropShadow.color")
        .unwrap();
    view.set_cursor(color_index);
    view.handle_key(&key("enter"));
    assert!(view.state().desktop_edit.is_some());
    for _ in 0.."#000000".len() {
        view.handle_key(&key("backspace"));
    }
    for ch in "bad".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert!(view.status().unwrap_or_default().contains("services.desktop"));
    assert_eq!(view.core().desktop.settings.effects.drop_shadow.color.raw, "#000000");
    view.handle_key(&key("escape"));
    assert!(view.state().desktop_edit.is_none());
    assert_eq!(view.page(), Page::Desktop);
    view.handle_key(&key("enter"));
    for _ in 0.."#000000".len() {
        view.handle_key(&key("backspace"));
    }
    for ch in "#112233".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    view.handle_key(&key("enter"));
    assert_eq!(view.core().desktop.settings.effects.drop_shadow.color.raw, "#112233");
    assert!(view.core().desktop_changes().iter().any(|change| {
        change.option_path == "services.desktop.effects.dropShadow.color"
            && change.value == "\"#112233\""
    }));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);

    navigate(&mut view, Page::Review);
    view.build_scene();
    let painted = view.painted_text();
    let summary = view.state().summary_lines(view.core()).join("\n");
    assert!(summary.contains("services.desktop.effects.dropShadow.color"), "{summary}");
    assert!(summary.contains("#112233"), "{summary}");
    assert!(painted.contains("effects.dropShadow.color"), "{painted}");
    assert!(painted.contains("#112233"), "{painted}");
    assert!(painted.contains("configuration.nix"));
    assert!(painted.contains("hardware.nix"));
    assert!(painted.contains("gen-0001"));
    assert!(painted.contains("secrets absent from Nix: true"));
    assert!(painted.contains("storage:"));
    assert!(view.nix_preview().join("\n").contains("#112233"));
    assert!(!view.hardware_preview().is_empty());
    assert!(view.hardware_preview()[0].contains("hardware.nix"));

    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::ResetDesktop)));
    assert!(!view.core().desktop.settings.effects.drop_shadow.enable);
    assert_eq!(view.core().desktop.settings.effects.drop_shadow.color.raw, "#000000");
    assert!(!view.state().changed_desktop_leaves().iter().any(|change| {
        change.path == "effects.dropShadow.enable" || change.path == "effects.dropShadow.color"
    }));
}

#[test]
fn gui_desktop_and_rio_edits_write_preview_and_reset_or_quit_restores_gen0() {
    let dir = stage("preview-hook");
    fs::create_dir_all(&dir).unwrap();
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .unwrap()
        .join("sys/src/lib/r9-desktop-config/fixtures/gen-0000-installer.cfg");
    let fixture = fs::read(fixture_path).unwrap();
    let source = dir.join("gen-0000.cfg");
    let preview = dir.join("r9-inst-preview.cfg");
    fs::write(&source, &fixture).unwrap();

    let mut core = new_core("preview-hook");
    let mut view = InstGui::new(&mut core, 1180, 760);
    view.configure_preview(&preview, &source);
    assert_eq!(view.preview_path(), Some(preview.as_path()));
    assert!(view.write_preview());
    assert!(view.take_preview_reload());
    let initial = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(initial.launch.startup_windows.len(), 1);
    assert_eq!(initial.launch.startup_windows[0].label.as_deref(), Some("installer"));

    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let shadow_index = view
        .state()
        .desktop_controls()
        .iter()
        .position(|control| control.path == "effects.dropShadow.enable")
        .unwrap();
    view.set_cursor(shadow_index);
    view.handle_key(&key("space"));
    assert!(view.take_preview_reload(), "desktop toggle requests a rio reload");
    let after_toggle = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert!(after_toggle.settings.effects.drop_shadow.enable);
    assert_eq!(after_toggle.launch, initial.launch);

    let color_index = view
        .state()
        .desktop_controls()
        .iter()
        .position(|control| control.path == "effects.dropShadow.color")
        .unwrap();
    view.set_cursor(color_index);
    view.handle_key(&key("enter"));
    for _ in 0.."#000000".len() {
        view.handle_key(&key("backspace"));
    }
    for ch in "#112233".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert!(view.take_preview_reload(), "live desktop edit requests a rio reload");
    view.handle_key(&key("enter"));
    let after_edit = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(after_edit.settings.effects.drop_shadow.color.raw, "#112233");
    assert_eq!(after_edit.launch, initial.launch);

    // An invalid edit must not rewrite the preview or request a reload.
    view.handle_key(&key("enter"));
    for _ in 0.."#112233".len() {
        view.handle_key(&key("backspace"));
    }
    for ch in "bad".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(
        r9_desktop_config::decode(&fs::read(&preview).unwrap())
            .unwrap()
            .settings
            .effects
            .drop_shadow
            .color
            .raw,
        "#112233"
    );
    assert!(!view.take_preview_reload());
    view.handle_key(&key("escape"));

    // A Rio behavior control also writes the preview and requests a reload.
    view.focus_control(&Control::List(ListId::Rio));
    view.set_cursor(0);
    let vdbar_before = view.core().desktop.vdbar_enable;
    view.handle_key(&key("space"));
    assert_ne!(view.core().desktop.vdbar_enable, vdbar_before);
    assert!(view.take_preview_reload(), "rio control change requests a rio reload");
    let after_rio = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(after_rio.launch, initial.launch);

    // Reset desktop restores the original gen-0000 bytes and reloads.
    navigate(&mut view, Page::Review);
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::ResetDesktop)));
    assert_eq!(fs::read(&preview).unwrap(), fixture);
    assert!(view.take_preview_reload());

    // Quit restore also returns to the original gen-0000 bytes.
    assert!(view.write_preview());
    assert!(view.take_preview_reload());
    assert!(view.restore_preview());
    assert_eq!(fs::read(&preview).unwrap(), fixture);
    assert!(view.take_preview_reload());
    assert_eq!(fs::read(&source).unwrap(), fixture);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn desktop_list_expands_and_keeps_rio_list_on_screen() {
    let mut core = new_core("desktop-list-expand");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Desktop);
    let count = view.state().desktop_controls().len();
    assert!(count > 30, "expected a long schema list, got {count}");
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, 0)).is_some());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, 12)).is_some());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, 30)).is_none());
    let desktop =
        view.hit_rect(&HitTarget::Control(Control::List(ListId::Desktop))).expect("desktop list");
    let rio = view.hit_rect(&HitTarget::Control(Control::List(ListId::Rio))).expect("rio list");
    assert!(desktop.max.y <= rio.min.y, "desktop list overlaps rio list: {desktop:?} {rio:?}");
    assert!(rio.dy() > 0);
    let thumb = view
        .hit_rect(&HitTarget::ListScrollbarThumb(ListId::Desktop))
        .expect("desktop list scrollbar thumb");
    assert!(thumb.max.y - thumb.min.y >= 24);

    // The schema list scales with the window instead of staying at seven rows.
    view.resize(900, 520);
    let short = view
        .hit_rect(&HitTarget::Control(Control::List(ListId::Desktop)))
        .expect("desktop list after resize");
    assert!(short.dy() < desktop.dy(), "desktop list should scale with window height");
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, 0)).is_some());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, 18)).is_none());
    let rio_short = view
        .hit_rect(&HitTarget::Control(Control::List(ListId::Rio)))
        .expect("rio list after resize");
    assert!(
        short.max.y <= rio_short.min.y,
        "desktop list overlaps rio list: {short:?} {rio_short:?}"
    );
}

#[test]
fn desktop_mouse_click_right_click_double_click_edit_and_outside_click() {
    let dir = stage("desktop-mouse");
    fs::create_dir_all(&dir).unwrap();
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .unwrap()
        .join("sys/src/lib/r9-desktop-config/fixtures/gen-0000-installer.cfg");
    let fixture = fs::read(fixture_path).unwrap();
    let source = dir.join("gen-0000.cfg");
    let preview = dir.join("r9-inst-preview.cfg");
    fs::write(&source, &fixture).unwrap();

    let mut core = new_core("desktop-mouse");
    let mut view = InstGui::new(&mut core, 1180, 1100);
    view.configure_preview(&preview, &source);
    assert!(view.write_preview());
    assert!(view.take_preview_reload());

    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let controls = view.state().desktop_controls();
    let preset = controls.iter().position(|control| control.path == "theme.preset").unwrap();
    let border = controls.iter().position(|control| control.path == "theme.borderWidth").unwrap();
    let focus_color =
        controls.iter().position(|control| control.path == "theme.colors.focusBorder").unwrap();
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Desktop, border)).is_some());

    // Single left click cycles an enum and previews the new theme immediately.
    let action = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, preset),
        MouseButton::Left,
        1,
    );
    assert_eq!(action, GuiAction::Changed);
    assert_eq!(view.core().desktop.settings.theme.preset, Preset::Dark);
    assert!(view.take_preview_reload());
    let preview_doc = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(preview_doc.settings.theme.preset, Preset::Dark);
    assert_ne!(view.theme(), InstTheme::classic());

    // Right click cycles the enum backward.
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, preset),
        MouseButton::Right,
        1,
    );
    assert_eq!(view.core().desktop.settings.theme.preset, Preset::Plan9Classic);
    assert!(view.take_preview_reload());

    // Right click decrements a numbered value; single left click increments it.
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, border),
        MouseButton::Right,
        1,
    );
    assert_eq!(view.core().desktop.settings.theme.border_width, 3);
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, border),
        MouseButton::Left,
        1,
    );
    assert_eq!(view.core().desktop.settings.theme.border_width, 4);

    // A real double-click's first click steps 4 -> 5; the second click restores
    // 4 and opens text editing with the caret visible at the end.
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, border),
        MouseButton::Left,
        1,
    );
    assert_eq!(view.core().desktop.settings.theme.border_width, 5);
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, border),
        MouseButton::Left,
        2,
    );
    assert_eq!(view.core().desktop.settings.theme.border_width, 4);
    assert!(
        view.state().desktop_edit.as_ref().is_some_and(|edit| edit.path == "theme.borderWidth")
    );
    view.build_scene();
    assert!(
        view.painted_text().contains("theme borderWidth = 4_"),
        "edited row should paint the caret: {}",
        view.painted_text()
    );

    // Typing updates live; clicking anywhere else commits and stops editing
    // while still dispatching the clicked control (Next goes to Review).
    let _ = view.handle_key(&key("backspace"));
    let _ = view.handle_key(&text_key("7"));
    assert_eq!(view.core().desktop.settings.theme.border_width, 7);
    assert!(view.take_preview_reload());
    let action = mouse_down_target(
        &mut view,
        &HitTarget::Control(Control::Button(ButtonId::Next)),
        MouseButton::Left,
        1,
    );
    assert_eq!(action, GuiAction::Changed);
    assert!(view.state().desktop_edit.is_none());
    assert_eq!(view.core().desktop.settings.theme.border_width, 7);
    assert_eq!(view.page(), Page::Services);

    // Double-clicking a string row opens editing too; Enter commits and stops.
    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let _ = mouse_down_target(
        &mut view,
        &HitTarget::ListRow(ListId::Desktop, focus_color),
        MouseButton::Left,
        2,
    );
    assert!(
        view.state()
            .desktop_edit
            .as_ref()
            .is_some_and(|edit| edit.path == "theme.colors.focusBorder")
    );
    let _ = view.handle_key(&key("enter"));
    assert!(view.state().desktop_edit.is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gui_positions_button_uses_real_layout_editor_keyboard_pointer_save_cancel() {
    let mut core = new_core("positions");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::AutoStart);
    view.focus_control(&Control::List(ListId::AutoStart));
    view.set_cursor(0);
    view.handle_key(&key("space"));
    assert!(view.core().auto_start_enabled("app.acme"));
    assert_eq_acme_placement(&view);

    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("Positions — mock rio desktop"), "{painted}");
    assert!(painted.contains("Acme"), "{painted}");
    assert!(painted.contains("1920 x 1080"), "{painted}");
    assert!(painted.contains("1920 x 1080".split_whitespace().next().unwrap()) || painted.contains("1920"));
    assert!(painted.contains("normalized"), "{painted}");

    let before = view.core().placement_for_app("app.acme").unwrap();
    assert!(matches!(before.geometry, PlacementGeometry::Normalized { .. }));
    view.handle_key(&key("right"));
    view.handle_key(&key("c"));
    view.build_scene();
    assert!(!view.painted_text().contains("1920 x 1080 (16:9)")
        || view.painted_text().contains("2560 x 1440"));
    view.handle_key(&key("s"));
    assert!(!view.editor_active());
    let after = view.core().placement_for_app("app.acme").unwrap();
    assert_ne!(after.geometry, before.geometry);
    assert!(matches!(after.geometry, PlacementGeometry::Normalized { .. }));
    assert_eq!(after.label.as_deref(), Some("Acme"));
    assert!(view.status().unwrap_or_default().contains("positions saved"));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);
    assert!(view.core().config_nix_buf.contains("startupWindows"));

    // Cancel preserves the previously saved placement.
    let saved_geometry = view.core().placement_for_app("app.acme").unwrap().geometry;
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    view.handle_key(&key("right"));
    view.handle_key(&key("escape"));
    assert!(!view.editor_active());
    assert_eq!(view.core().placement_for_app("app.acme").unwrap().geometry, saved_geometry);
    assert!(view.status().unwrap_or_default().contains("cancelled"));

    // Pointer drag on the canvas forwards to D2 LayoutEditor.
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    let canvas = view.hit_rect(&HitTarget::EditorCanvas).unwrap();
    let seeded = view.core().placement_for_app("app.acme").unwrap();
    let (wx, wy, ww, wh) = seeded.preview_rect(1920, 1080);
    let x = canvas.min.x + (((canvas.dx() as i64) * (wx + ww / 2) / 1920).max(1) as i32);
    let y = canvas.min.y + (((canvas.dy() as i64) * (wy + wh / 2) / 1080).max(1) as i32);
    let down = view.handle_mouse_down(&r9_gpui::MouseDownEvent {
        button: r9_gpui::MouseButton::Left,
        position: r9_gpui::Point::new(r9_gpui::px(x as f32), r9_gpui::px(y as f32)),
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    });
    assert!(down == GuiAction::Changed || down == GuiAction::None);
    let moved = view.handle_mouse_move(&r9_gpui::MouseMoveEvent {
        position: r9_gpui::Point::new(r9_gpui::px((x + 24) as f32), r9_gpui::px((y + 16) as f32)),
        pressed_button: Some(r9_gpui::MouseButton::Left),
        modifiers: Default::default(),
    });
    assert_eq!(moved, GuiAction::Changed);
    view.handle_mouse_up(&r9_gpui::MouseUpEvent {
        button: r9_gpui::MouseButton::Left,
        position: r9_gpui::Point::new(r9_gpui::px((x + 24) as f32), r9_gpui::px((y + 16) as f32)),
        modifiers: Default::default(),
        click_count: 1,
    });
    view.handle_key(&key("m"));
    view.handle_key(&key("s"));
    assert!(!view.editor_active());
    let dragged = view.core().placement_for_app("app.acme").unwrap();
    assert!(matches!(dragged.geometry, PlacementGeometry::Pixels { .. }));
    assert!(view.core().validate_layer1_contributor_closure().is_ok());

    // Injection seam still accepts a mock editor.
    let called = Rc::new(RefCell::new(false));
    let factory_called = called.clone();
    let factory: inst::widget::editor::PositionsEditorFactory = Rc::new(move |apps, windows| {
        *factory_called.borrow_mut() = true;
        Box::new(MockEditor::new(apps, windows))
    });
    view.set_positions_factory(factory);
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    assert!(!view.build_scene().is_empty());
    assert!(*called.borrow());
    view.build_scene();
    assert!(view.painted_text().contains("Mock rio positions"));
    click_target(&mut view, HitTarget::EditorSave);
    assert!(!view.editor_active());
}

fn assert_eq_acme_placement(view: &InstGui<'_>) {
    let placement = view.core().placement_for_app("app.acme").expect("placement");
    assert!(matches!(placement.geometry, PlacementGeometry::Normalized { .. }));
    assert!(view.state().startup_windows.iter().any(|window| window.command == "acme"));
}


struct MockEditor {
    windows: Vec<EditorWindowView>,
}

impl MockEditor {
    fn new(_apps: Vec<EditorApp>, _windows: Vec<StartupWindow>) -> Self {
        Self {
            windows: vec![EditorWindowView {
                id: 1,
                label: "mock-window".to_owned(),
                command: "acme".to_owned(),
                x: 20,
                y: 30,
                width: 320,
                height: 200,
                workspace: 3,
                focused: true,
                selected: true,
            }],
        }
    }
}

impl PositionsEditor for MockEditor {
    fn title(&self) -> &str {
        "Mock rio positions"
    }

    fn canvas(&self) -> EditorCanvasView {
        EditorCanvasView {
            width: 1280,
            height: 720,
            resolution: "1280x720".to_owned(),
            geometry_mode: "normalized".to_owned(),
            interaction_mode: "move".to_owned(),
            grid_snap: true,
            focused: Some(1),
            windows: self.windows.clone(),
            notice: None,
        }
    }

    fn handle_key(&mut self, _key: EditorKey) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_down(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_move(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_up(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn startup_windows(&self) -> Vec<StartupWindow> {
        vec![StartupWindow {
            command: "acme".to_owned(),
            x: GeometryValue::Text("25%".to_owned()),
            y: GeometryValue::Text("30%".to_owned()),
            width: GeometryValue::Text("50%".to_owned()),
            height: GeometryValue::Text("40%".to_owned()),
            label: Some("Acme".to_owned()),
            workspace: 5,
        }]
    }
}

#[test]
fn gui_destructive_confirmation_syncs_core_and_staging_requires_explicit_authorization() {
    let mut core = new_core("commit-reentry");
    let mut view = InstGui::with_reentry(&mut core, 1180, 760, true);
    fill_valid_user(&mut view);
    navigate(&mut view, Page::Identity);
    view.build_scene();
    let identity_text = view.painted_text();
    assert!(identity_text.contains("Reinstall warning"), "{identity_text}");
    assert!(identity_text.contains(RESET_CONFIRM_PHRASE), "{identity_text}");
    navigate(&mut view, Page::Commit);
    assert!(view.state().reentry);
    assert!(view.core().is_reentry());

    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(view.status().unwrap_or_default().contains("authorization"));
    assert!(!view.core().factory_reset_authorized());

    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::DestructiveAck)));
    assert!(view.state().confirm_checkbox);
    assert!(view.core().reset_ack_checkbox);
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(view.status().unwrap_or_default().contains("ERASE"));
    assert!(!view.core().factory_reset_authorized());

    assert!(view.focus_control(&Control::Field(FieldId::ErasePhrase)));
    for ch in "ERASE".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().erase_phrase, "ERASE");
    assert_eq!(view.core().reset_confirm_phrase, "ERASE");
    assert!(view.core().reset_confirmation_satisfied());
    view.build_scene();
    assert!(view.painted_text().contains("ERASE"));
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::Commit
    );
    assert!(view.core().factory_reset_authorized());
    let auth = view.commit_authorization().expect("authorization");
    assert!(auth.factory_reset);
    assert!(auth.destructive);
    assert!(auth.reentry);
    assert!(auth.checkbox);
    assert_eq!(auth.phrase.as_deref(), Some("ERASE"));
    assert_eq!(*view.apply_phase(), inst::widget::flow::ApplyPhase::Validating);
    let digest = view.stage_validated_config().expect("stage after confirmation");
    assert_eq!(digest.len(), 64);
    assert_eq!(*view.apply_phase(), inst::widget::flow::ApplyPhase::Ready);
    let stage_dir = view.core().stage_dir.clone();
    let staged_config = fs::read_to_string(stage_dir.join("configuration.nix")).unwrap();
    let staged_hardware = fs::read_to_string(stage_dir.join("hardware.nix")).unwrap();
    assert!(!staged_config.contains("correct-horse-battery"));
    assert!(!staged_hardware.contains("correct-horse-battery"));
    assert!(!staged_config.contains("ERASE"));
    assert!(stage_dir.join("closure.manifest").is_file());
    let _ = fs::remove_dir_all(&stage_dir);

    // Fresh installs require checkbox but not ERASE.
    let mut core = new_core("commit-fresh");
    let mut view = InstGui::new(&mut core, 1180, 760);
    fill_valid_user(&mut view);
    navigate(&mut view, Page::Commit);
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::ErasePhrase))).is_none());
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::DestructiveAck)));
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::Commit
    );
    assert!(view.core().factory_reset_authorized());
    let auth = view.commit_authorization().expect("authorization");
    assert!(auth.factory_reset);
    assert!(!auth.reentry);
    assert!(auth.phrase.is_none());
    let stage_dir = view.core().stage_dir.clone();
    view.stage_validated_config().expect("fresh stage");
    let _ = fs::remove_dir_all(&stage_dir);

    // Validation failure blocks apply and reports the error clearly.
    let mut core = new_core("commit-invalid");
    let mut view = InstGui::new(&mut core, 1180, 760);
    fill_valid_user(&mut view);
    view.core_mut().on_user_edited_config_nix("{ this is not nix".to_owned());
    navigate(&mut view, Page::Commit);
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::DestructiveAck)));
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(
        view.status().unwrap_or_default().contains("blocked")
            || view.status().unwrap_or_default().contains("validation"),
        "{:?}",
        view.status()
    );
    assert!(matches!(view.apply_phase(), inst::widget::flow::ApplyPhase::Failed(_)));
}

#[test]
fn gui_paints_the_applying_phase_while_apply_runs() {
    let mut core = new_core("applying");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Commit);
    view.set_apply_phase(inst::widget::flow::ApplyPhase::Applying);
    view.build_scene();
    assert!(view.painted_text().contains("apply phase: applying"), "{}", view.painted_text());
}

#[test]
fn gui_quit_and_browsing_preserve_core_and_never_stage_before_apply() {
    let mut core = new_core("preserve");
    let config_before = core.config_nix_buf.clone();
    let hardware_before = core.hardware_nix_buf.clone();
    let sysname_before = core.sysname.clone();
    let domain_before = core.domain.clone();
    let validation_before = core.last_validation.clone();
    let stage_dir = core.stage_dir.clone();
    let mut view = InstGui::new(&mut core, 1180, 760);
    for _ in 0..5 {
        let _ = view.build_scene();
    }
    assert_eq!(view.handle_key(&key("escape")), GuiAction::Quit);
    assert_eq!(view.core().config_nix_buf, config_before);
    assert_eq!(view.core().hardware_nix_buf, hardware_before);
    assert_eq!(view.core().sysname, sysname_before);
    assert_eq!(view.core().domain, domain_before);
    assert_eq!(view.core().last_validation, validation_before);
    assert!(!stage_dir.exists(), "Welcome/quit must not stage files");
    drop(view);

    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Identity);
    navigate(&mut view, Page::UserNetwork);
    navigate(&mut view, Page::Review);
    navigate(&mut view, Page::Commit);
    assert_eq!(view.core().config_nix_buf, config_before);
    assert_eq!(view.core().hardware_nix_buf, hardware_before);
    assert!(!stage_dir.exists());
    assert_eq!(view.handle_key(&key("q")), GuiAction::Quit);
    drop(view);
    assert_eq!(core.config_nix_buf, config_before);
    assert_eq!(core.hardware_nix_buf, hardware_before);
    let _ = fs::remove_dir_all(&stage_dir);
}

#[test]
fn gui_package_source_remote_fields_update_core_package_source_state() {
    let mut core = new_core("package-source");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Packages);
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::RemoteIndex))).is_none());
    view.focus_control(&Control::Choice(ChoiceId::PackageSource));
    view.handle_key(&key("space"));
    assert!(view.state().package_source_is_remote());
    assert!(matches!(view.core().package_source.source, PackageSource::RemoteSignedIndex { .. }));
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::RemoteIndex))).is_some());
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::RemotePubkey))).is_some());
    view.set_field(FieldId::RemoteIndex, "https://user:pass@packages.example/index");
    assert!(view.state().field_error(FieldId::RemoteIndex).is_some());
    view.set_field(FieldId::RemoteIndex, "https://packages.example/index");
    view.set_field(FieldId::RemoteIndexPath, "/index/r9pkgs.idx");
    let pubkey = "cd".repeat(32);
    view.set_field(FieldId::RemotePubkey, &pubkey);
    assert!(view.state().field_error(FieldId::RemoteIndex).is_none());
    assert!(view.state().field_error(FieldId::RemotePubkey).is_none());
    assert_eq!(
        view.core().package_source.source,
        PackageSource::RemoteSignedIndex {
            endpoint: "https://packages.example/index".to_owned()
        }
    );
    assert_eq!(view.core().package_source.index_path.as_deref(), Some("/index/r9pkgs.idx"));
    assert_eq!(view.core().package_source.pubkey_hex.as_deref(), Some(pubkey.as_str()));
    assert!(!view.core().config_nix_buf.contains("user:pass"));
    view.focus_control(&Control::Choice(ChoiceId::PackageSource));
    view.handle_key(&key("space"));
    assert_eq!(view.core().package_source.source, PackageSource::LocalCatalog);
    assert_eq!(view.state().package_source_label(), "local catalog/cache");
}

#[test]
fn packages_list_fills_the_window_and_wheel_scrolls_with_a_list_scrollbar() {
    let mut core = new_core("package-list-scroll");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Packages);
    let rows = view.state().package_rows().to_vec();
    let coreutils = rows.iter().position(|row| row.id == "coreutils").expect("coreutils");
    assert!(rows.iter().any(|row| row.id == "games"));
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Packages, coreutils)).is_some());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Packages, 0)).is_some());
    let thumb = view
        .hit_rect(&HitTarget::ListScrollbarThumb(ListId::Packages))
        .expect("list scrollbar thumb");
    let track = view
        .hit_rect(&HitTarget::ListScrollbarTrack(ListId::Packages))
        .expect("list scrollbar track");
    let list = view
        .hit_rect(&HitTarget::Control(Control::List(ListId::Packages)))
        .expect("packages list");
    assert!(thumb.max.y - thumb.min.y >= 24);
    assert!(track.min.y <= thumb.min.y && thumb.max.y <= track.max.y);

    let x = (list.min.x + list.max.x) / 2;
    let y = (list.min.y + list.max.y) / 2;
    assert_eq!(view.handle_scroll_at(-10.0, x, y), GuiAction::Changed);
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Packages, 0)).is_none());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Packages, 10)).is_some());

    // Dragging the list thumb back to the top restores the first rows.
    let thumb = view.hit_rect(&HitTarget::ListScrollbarThumb(ListId::Packages)).unwrap();
    let track = view.hit_rect(&HitTarget::ListScrollbarTrack(ListId::Packages)).unwrap();
    let drag_x = (thumb.min.x + thumb.max.x) / 2;
    let drag_y = (thumb.min.y + thumb.max.y) / 2;
    let _ = view.handle_click(drag_x, drag_y);
    let top_y = track.min.y;
    let top = r9_gpui::Point::new(r9_gpui::px(drag_x as f32), r9_gpui::px(top_y as f32));
    let _ = view.handle_mouse_move(&MouseMoveEvent {
        position: top,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    let _ = view.handle_mouse_up(&MouseUpEvent {
        button: MouseButton::Left,
        position: top,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Packages, 0)).is_some());
}

#[test]
fn services_list_fills_the_window_and_wheel_scrolls_with_a_list_scrollbar() {
    let mut core = new_core("service-list-scroll");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Services);
    let rows = view.state().service_rows().len();
    assert!(rows > 30, "expected a long service catalog, got {rows}");
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 0)).is_some());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 30)).is_none());
    let thumb = view
        .hit_rect(&HitTarget::ListScrollbarThumb(ListId::Services))
        .expect("services list scrollbar thumb");
    let track = view
        .hit_rect(&HitTarget::ListScrollbarTrack(ListId::Services))
        .expect("services list scrollbar track");
    let list = view
        .hit_rect(&HitTarget::Control(Control::List(ListId::Services)))
        .expect("services list");
    assert!(thumb.max.y - thumb.min.y >= 24);
    assert!(track.min.y <= thumb.min.y && thumb.max.y <= track.max.y);
    let tall = list.dy();

    // The list scales with the window instead of staying at a fixed row count.
    view.resize(900, 520);
    let short = view
        .hit_rect(&HitTarget::Control(Control::List(ListId::Services)))
        .expect("services list after resize");
    assert!(short.dy() < tall, "services list should scale with window height");
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 18)).is_none());

    let x = (short.min.x + short.max.x) / 2;
    let y = (short.min.y + short.max.y) / 2;
    assert_eq!(view.handle_scroll_at(-10.0, x, y), GuiAction::Changed);
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 0)).is_none());
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 10)).is_some());

    // Dragging the list thumb back to the top restores the first rows.
    let thumb = view.hit_rect(&HitTarget::ListScrollbarThumb(ListId::Services)).unwrap();
    let track = view.hit_rect(&HitTarget::ListScrollbarTrack(ListId::Services)).unwrap();
    let drag_x = (thumb.min.x + thumb.max.x) / 2;
    let drag_y = (thumb.min.y + thumb.max.y) / 2;
    let _ = view.handle_click(drag_x, drag_y);
    let top_y = track.min.y;
    let top = r9_gpui::Point::new(r9_gpui::px(drag_x as f32), r9_gpui::px(top_y as f32));
    let _ = view.handle_mouse_move(&MouseMoveEvent {
        position: top,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    let _ = view.handle_mouse_up(&MouseUpEvent {
        button: MouseButton::Left,
        position: top,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    assert!(view.hit_rect(&HitTarget::ListRow(ListId::Services, 0)).is_some());
}

#[test]
fn graphical_display_requires_the_window_system_serving_wsys() {
    // The gen-0000 installer session on raspi4b has #i bound at /dev/draw
    // but no rio serving /dev/wsys: draw alone must not select the GUI.
    let draw_only = stage("display-draw-only");
    fs::create_dir_all(draw_only.join("draw")).unwrap();
    assert!(!inst::gui::display_available_in(&draw_only));

    fs::create_dir_all(draw_only.join("wsys")).unwrap();
    assert!(inst::gui::display_available_in(&draw_only));
    let _ = fs::remove_dir_all(&draw_only);

    // A #G clone factory alone still needs the window system.
    let gpu_only = stage("display-gpu-only");
    fs::create_dir_all(gpu_only.join("gpu")).unwrap();
    fs::write(gpu_only.join("gpu/clone"), b"").unwrap();
    assert!(!inst::gui::display_available_in(&gpu_only));
    fs::create_dir_all(gpu_only.join("wsys")).unwrap();
    assert!(inst::gui::display_available_in(&gpu_only));
    let _ = fs::remove_dir_all(&gpu_only);

    // /dev/wsys alone, with no draw surface, is not a display either.
    let wsys_only = stage("display-wsys-only");
    fs::create_dir_all(wsys_only.join("wsys")).unwrap();
    assert!(!inst::gui::display_available_in(&wsys_only));
    let _ = fs::remove_dir_all(&wsys_only);
}

#[test]
fn gui_resize_refits_the_scene_to_the_new_window_size() {
    let mut core = new_core("resize");
    let mut view = InstGui::new(&mut core, 1180, 760);
    assert_eq!(view.build_scene().bounds, r9_draw::Rectangle::from_coords(0, 0, 1180, 760));
    view.resize(900, 600);
    assert_eq!(view.build_scene().bounds, r9_draw::Rectangle::from_coords(0, 0, 900, 600));
    assert!(view.painted_text().contains("Welcome"));
    // The same minimums as InstGui::new apply to tiny resizes.
    view.resize(100, 100);
    assert_eq!(view.build_scene().bounds, r9_draw::Rectangle::from_coords(0, 0, 640, 480));
}

#[test]
fn gui_long_pages_have_a_scrollbar_that_scrolls_hidden_controls_into_view() {
    let mut core = new_core("scrollbar");
    let mut view = InstGui::new(&mut core, 900, 520);
    navigate(&mut view, Page::UserNetwork);
    let thumb = view.hit_rect(&HitTarget::ScrollbarThumb).expect("scrollbar thumb");
    let track = view.hit_rect(&HitTarget::ScrollbarTrack).expect("scrollbar track");
    assert!(track.dy() > thumb.dy());
    let connectivity = Control::Button(ButtonId::CheckConnectivity);
    let before = view.hit_rect(&HitTarget::Control(connectivity.clone())).unwrap();
    assert!(
        before.min.y > track.max.y,
        "the connectivity button starts below the viewport: {before:?} vs {track:?}"
    );

    // Clicking the track below the thumb pages the hidden controls into view.
    let track_x = (track.min.x + track.max.x) / 2;
    for _ in 0..4 {
        let _ = view.handle_click(track_x, track.max.y - 2);
    }
    let after = view.hit_rect(&HitTarget::Control(connectivity.clone())).unwrap();
    assert!(
        after.min.y < track.max.y && after.max.y > track.min.y,
        "the connectivity button scrolls into view: {after:?} vs {track:?}"
    );

    // Dragging the thumb back to the top restores the top of the page.
    let thumb_now = view.hit_rect(&HitTarget::ScrollbarThumb).unwrap();
    let start = r9_gpui::Point::new(
        r9_gpui::px(((thumb_now.min.x + thumb_now.max.x) / 2) as f32),
        r9_gpui::px(((thumb_now.min.y + thumb_now.max.y) / 2) as f32),
    );
    let down = MouseDownEvent {
        button: MouseButton::Left,
        position: start,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: true,
    };
    let _ = view.handle_mouse_down(&down);
    let top = r9_gpui::Point::new(r9_gpui::px(track_x as f32), r9_gpui::px(track.min.y as f32));
    let mv = MouseMoveEvent {
        position: top,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    };
    assert_eq!(view.handle_mouse_move(&mv), GuiAction::Changed);
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: top,
        modifiers: Modifiers::default(),
        click_count: 1,
    };
    let _ = view.handle_mouse_up(&up);
    let restored = view.hit_rect(&HitTarget::Control(connectivity)).unwrap();
    assert!(restored.min.y > track.max.y, "dragging to the top restores scroll: {restored:?}");

    // Alt+Down scrolls the page without changing wizard steps.
    let alt_down = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers { alt: true, ..Modifiers::default() },
            key: "down".to_owned(),
            key_char: None,
        },
        text: None,
        is_held: false,
    };
    assert_eq!(view.handle_key(&alt_down), GuiAction::Changed);
    assert_eq!(view.page(), Page::UserNetwork);
}

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .expect("repo root")
        .to_path_buf()
}

fn scene_quads(scene: &r9_gpui::scene::Scene) -> Vec<&r9_gpui::scene::Quad> {
    scene
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            r9_gpui::scene::ScenePrimitive::Quad(quad) => Some(quad),
            _ => None,
        })
        .collect()
}

fn quad_color_count(scene: &r9_gpui::scene::Scene, color: r9_draw::Color) -> usize {
    scene_quads(scene)
        .into_iter()
        .filter(|quad| quad.background == color)
        .count()
}

fn sprite_masks(scene: &r9_gpui::scene::Scene) -> Vec<Vec<u8>> {
    scene
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            r9_gpui::scene::ScenePrimitive::MonochromeSprite(sprite) => Some(sprite.mask.clone()),
            _ => None,
        })
        .collect()
}

fn nerd_fonts() -> std::path::PathBuf {
    repo_root().join("xtask/fixtures/fonts/nerd")
}

#[test]
fn live_theme_control_edit_rethemes_scene_and_writes_preview() {
    let dir = stage("live-theme");
    fs::create_dir_all(&dir).unwrap();
    let fixture = fs::read(
        repo_root().join("sys/src/lib/r9-desktop-config/fixtures/gen-0000-installer.cfg"),
    )
    .unwrap();
    let source = dir.join("gen-0000.cfg");
    let preview = dir.join("r9-inst-preview.cfg");
    fs::write(&source, &fixture).unwrap();

    let mut core = new_core("live-theme");
    let mut view = InstGui::new(&mut core, 1180, 760);
    view.configure_preview(&preview, &source);
    assert!(view.write_preview());
    assert!(view.take_preview_reload());

    // Default gen-0000/classic theme paints the classic shared roles.
    let classic = view.theme();
    assert_eq!(classic, InstTheme::classic());
    let classic_scene = view.build_scene();
    assert!(quad_color_count(&classic_scene, classic.bg) >= 1);
    assert!(quad_color_count(&classic_scene, classic.sidebar_bg) >= 1);

    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let preset_index = view
        .state()
        .desktop_controls()
        .iter()
        .position(|control| control.path == "theme.preset")
        .expect("theme.preset control");
    view.set_cursor(preset_index);
    view.handle_key(&key("space"));
    assert_eq!(view.core().desktop.settings.theme.preset, Preset::Dark);
    assert!(view.take_preview_reload(), "preset edit writes preview and reloads rio");
    let preview_doc = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(preview_doc.settings.theme.preset, Preset::Dark);

    // The next frame re-themes all inner controls live from the same core state.
    let dark = view.theme();
    assert_eq!(dark, InstTheme::from_desktop(&view.core().desktop.settings));
    assert_ne!(dark.bg, classic.bg);
    assert_ne!(dark.sidebar_bg, classic.sidebar_bg);
    assert_ne!(dark.text, classic.text);
    let dark_scene = view.build_scene();
    assert!(quad_color_count(&dark_scene, dark.bg) >= 1);
    assert!(quad_color_count(&dark_scene, dark.sidebar_bg) >= 1);
    assert!(quad_color_count(&dark_scene, dark.card) >= 1);
    assert!(quad_color_count(&dark_scene, dark.accent) >= 1);

    // Cycling back to classic restores the classic roles.
    view.handle_key(&key("space"));
    assert_eq!(view.core().desktop.settings.theme.preset, Preset::Light);
    view.handle_key(&key("space"));
    assert_eq!(view.core().desktop.settings.theme.preset, Preset::Plan9Classic);
    let restored = view.build_scene();
    let theme = view.theme();
    assert_eq!(theme, classic);
    assert!(quad_color_count(&restored, classic.bg) >= 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn live_font_change_updates_metrics_glyph_tiles_and_hit_rects_without_stale_tiles() {
    let fonts = nerd_fonts();
    let primary = fonts.join("HackNerdFontMono-Regular.ttf").to_string_lossy().into_owned();
    let fallback = fonts.join("DejaVuSansMNerdFontMono-Regular.ttf").to_string_lossy().into_owned();

    let mut core = new_core("live-font");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Packages);
    view.core_mut()
        .set_desktop_font(
            FontSource::Ttf,
            Some(primary.clone()),
            0,
            "normal",
            true,
            2,
            vec![fallback.clone()],
        )
        .unwrap();

    let scene1 = view.build_scene();
    let gen1 = view.painter_font_generation();
    let (w1, h1) = view.painter_cell_size();
    let (w1_large, h1_large) = view.painter_cell_size_at(2);
    let sizes1 = [(w1 * h1) as usize, (w1_large * h1_large) as usize];
    let row1 = view.hit_rect(&HitTarget::ListRow(ListId::Packages, 0)).expect("package row");
    let masks1 = sprite_masks(&scene1);
    assert!(!masks1.is_empty(), "package page paints glyph tiles");
    assert!(view.painter_atlas_tiles() > 0);
    assert!(
        masks1.iter().all(|mask| sizes1.contains(&mask.len())),
        "ttf tiles use the current scale-1/scale-2 cell metrics"
    );

    // Larger size and scale change painter metrics, row layout and tiles.
    view.core_mut()
        .set_desktop_font(
            FontSource::Ttf,
            Some(primary.clone()),
            24,
            "normal",
            true,
            4,
            vec![fallback.clone()],
        )
        .unwrap();
    let scene2 = view.build_scene();
    let gen2 = view.painter_font_generation();
    let (w2, h2) = view.painter_cell_size();
    let (w2_large, h2_large) = view.painter_cell_size_at(2);
    let sizes2 = [(w2 * h2) as usize, (w2_large * h2_large) as usize];
    let row2 = view.hit_rect(&HitTarget::ListRow(ListId::Packages, 0)).expect("package row");
    let masks2 = sprite_masks(&scene2);
    assert!(gen2 > gen1, "font change bumps glyph generation");
    assert!(w2 > w1 && h2 > h1, "cell metrics grow with size/scale: {w1}x{h1} -> {w2}x{h2}");
    assert!(row2.dy() > row1.dy(), "list row height follows font metrics");
    assert!(view.painter_atlas_tiles() > 0, "new generation repopulates atlas");
    assert_ne!(masks1, masks2, "glyph masks change with the font");
    assert!(
        masks2.iter().all(|mask| sizes2.contains(&mask.len())),
        "new tiles match new cell metrics (no stale old-size tiles)"
    );
    assert!(
        masks2.iter().all(|mask| !sizes1.contains(&mask.len()) || (w2 * h2) as usize == mask.len()),
        "old-size tiles were invalidated"
    );
    assert!(
        scene_quads(&scene2).iter().any(|quad| quad.bounds == row2),
        "painted list row matches the hit rectangle after font change"
    );

    // Antialias change bumps generation, rebuilds tiles and changes coverage.
    view.core_mut()
        .set_desktop_font(
            FontSource::Ttf,
            Some(primary),
            24,
            "normal",
            false,
            4,
            vec![fallback],
        )
        .unwrap();
    let scene3 = view.build_scene();
    let gen3 = view.painter_font_generation();
    let masks3 = sprite_masks(&scene3);
    assert!(gen3 > gen2, "antialias change bumps glyph generation");
    assert!(view.painter_atlas_tiles() > 0);
    assert_ne!(masks2, masks3, "antialias changes rasterized coverage");
    assert!(
        masks3.iter().flatten().all(|&byte| byte == 0 || byte == 255),
        "antialias off produces binary coverage"
    );
}

#[test]
fn geometry_radius_scrollbar_bevel_and_shadow_settings_affect_scene_primitives() {
    let mut core = new_core("geometry");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Services);
    view.core_mut()
        .update_desktop_settings(|raw| {
            raw.theme_border_width = 2;
            raw.theme_menu_corner_radius = 9;
            raw.theme_menu_item_corner_radius = 5;
            raw.theme_menu_item_gap = 3;
            raw.theme_menu_item_inset = 4;
            raw.theme_window_bevel_enable = true;
            raw.theme_menu_item_bevel_enable = true;
            raw.theme_menu_item_bevel_thickness = 2;
            raw.theme_scrollbar_track_corner_radius = 6;
            raw.theme_scrollbar_thumb_corner_radius = 7;
            raw.shadow_enable = true;
            raw.shadow_offset_x = 6;
            raw.shadow_offset_y = 4;
            raw.shadow_radius = 10;
            raw.shadow_spread = 2;
            raw.shadow_color = "#112233".into();
            raw.shadow_opacity = 60;
        })
        .unwrap();

    let theme = view.theme();
    assert_eq!(theme.panel_radius, 9.0);
    assert_eq!(theme.control_radius, 5.0);
    assert_eq!(theme.border_width, 2.0);
    assert_eq!(theme.item_gap, 3);
    assert_eq!(theme.item_inset, 4);
    assert_eq!(theme.scrollbar_track_radius, 6.0);
    assert_eq!(theme.scrollbar_thumb_radius, 7.0);
    assert!(theme.window_bevel);
    assert!(theme.item_bevel);
    assert_eq!(theme.item_bevel_thickness, 2);
    let shadow = theme.shadow.expect("drop shadow enabled");

    let scene = view.build_scene();
    let quads = scene_quads(&scene);
    assert!(
        scene
            .primitives()
            .iter()
            .any(|primitive| matches!(primitive, r9_gpui::scene::ScenePrimitive::Shadow(s) if s.color == shadow.color)),
        "drop shadow projects into scene primitives"
    );
    assert!(
        quads.iter().any(|quad| quad.corner_radii == [theme.control_radius; 4]),
        "control radius reaches inner controls"
    );
    assert!(
        quads.iter().any(|quad| quad.border_widths == [theme.border_width; 4]),
        "border width reaches inner controls"
    );
    assert!(
        quads.iter().any(|quad| {
            quad.background == theme.scrollbar_track
                && quad.corner_radii == [theme.scrollbar_track_radius; 4]
        }),
        "scrollbar track uses scrollbar radius"
    );
    assert!(
        quads.iter().any(|quad| {
            quad.background == theme.scrollbar_thumb
                && quad.corner_radii == [theme.scrollbar_thumb_radius; 4]
        }),
        "scrollbar thumb uses scrollbar radius"
    );
    assert!(
        quads.iter().any(|quad| {
            quad.background == InstTheme::bevel_highlight(theme.card)
                || quad.background == InstTheme::bevel_highlight(theme.sidebar_bg)
        }),
        "item bevel paints highlight edges"
    );
    // The same panel radius reaches full-page panels on pages that draw them.
    navigate(&mut view, Page::Welcome);
    let welcome_scene = view.build_scene();
    assert!(
        scene_quads(&welcome_scene)
            .iter()
            .any(|quad| quad.corner_radii == [theme.panel_radius; 4]),
        "panel radius reaches full-page panels"
    );
    navigate(&mut view, Page::Services);
    let scene = view.build_scene();

    // itemGap/itemInset affect list layout and painted/hit rects stay in sync.
    let list = view.hit_rect(&HitTarget::Control(Control::List(ListId::Services))).unwrap();
    let row0 = view.hit_rect(&HitTarget::ListRow(ListId::Services, 0)).unwrap();
    let row1 = view.hit_rect(&HitTarget::ListRow(ListId::Services, 1)).unwrap();
    let row_h = (view.painter_cell_size().1 + 6).max(20);
    assert_eq!(row0.min.x, list.min.x + 4 + theme.item_inset);
    assert_eq!(row1.min.y - row0.min.y, row_h + theme.item_gap);
    assert_eq!(row0.dy(), row_h - 2);
    assert!(
        scene_quads(&scene).iter().any(|quad| quad.bounds == row0),
        "painted row matches hit rect with gap/inset"
    );

    // Extreme preview values clamp radii/widths instead of producing unusable controls.
    view.core_mut()
        .update_desktop_settings(|raw| {
            raw.theme_border_width = 16;
            raw.theme_menu_corner_radius = 64;
            raw.theme_menu_item_corner_radius = 32;
            raw.theme_menu_item_gap = 16;
            raw.theme_menu_item_inset = 16;
            raw.theme_scrollbar_track_corner_radius = 32;
            raw.theme_scrollbar_thumb_corner_radius = 32;
        })
        .unwrap();
    let clamped = view.theme();
    assert_eq!(clamped.panel_radius, MAX_PANEL_RADIUS);
    assert_eq!(clamped.border_width, MAX_INNER_BORDER_WIDTH as f32);
    let clamped_scene = view.build_scene();
    for quad in scene_quads(&clamped_scene) {
        for radius in quad.corner_radii {
            assert!(radius <= MAX_PANEL_RADIUS, "radius clamped: {radius}");
        }
        for width in quad.border_widths {
            assert!(width <= MAX_INNER_BORDER_WIDTH as f32, "border clamped: {width}");
        }
    }
}
