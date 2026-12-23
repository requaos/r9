use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use inst::gui::{ButtonId, CheckboxId, ChoiceId, Control, GuiAction, HitTarget, InstGui, ListId};
use inst::widget::editor::{
    EditorApp, EditorCanvasView, EditorKey, EditorResult, EditorWindowView, PositionsEditor,
};
use inst::widget::flow::{
    ConnectivityStatus, FieldId, Page, ProbeState, StubNetworkProbe, WifiNetwork, WifiSecurity,
};
use inst::widget::text::SecretString;
use inst::wizard::{GIB, HardwareInventory, ProbedDisk, ProbedNic, TopologyChoice, WizardCore};
use r9_draw::Point;
use r9_draw::input::{BUTTON_1, MouseEvent};
use r9_gpui::event::EventLoop;
use r9_gpui::{KeyDownEvent, Keystroke};
use r9_nixcfg::r9_desktop_config::{GeometryValue, StartupWindow};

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

fn navigate(view: &mut InstGui<'_>, page: Page) {
    click_target(view, HitTarget::Step(page.index()));
    assert_eq!(view.page(), page);
}

fn fill_valid_user(view: &mut InstGui<'_>) {
    {
        let state = view.state_mut();
        state.username = "alice".to_owned();
        state.password = SecretString::new("correct-horse-battery");
        state.password_confirm = SecretString::new("correct-horse-battery");
        state.revalidate_fields();
    }
    view.sync_state();
}

#[test]
fn gui_renders_real_text_widgets_across_all_nine_steps() {
    let mut core = new_core("nine");
    let mut view = InstGui::new(&mut core, 1180, 760);
    assert_eq!(Page::ALL.len(), 9);
    assert_eq!(view.page(), Page::Welcome);
    let mut total_sprites = 0usize;
    for (index, page) in Page::ALL.iter().enumerate() {
        navigate(&mut view, *page);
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
            Page::Services => &["service catalog", "x86_64/aarch64", "desktop"],
            Page::Packages => &["package source", "r9pkgs", "required by"],
            Page::AutoStart => &["auto-start programs", "Positions", "command acme"],
            Page::Review => &["configuration.nix", "hardware.nix", "storage", "gen-0000"],
            Page::Commit => &["DESTRUCTIVE APPLY", "validation:", "authorization"],
        };
        for needle in expected {
            assert!(painted.contains(needle), "page {page:?} missing {needle:?} in:\n{painted}");
        }
        assert!(view.painter_atlas_tiles() > 0, "page {page:?} rendered no glyph tiles");
        let _ = index;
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
    // Existing default "desk" is live; an invalid suffix is rejected live and
    // never reaches the core, while deleting/typing valid text updates it.
    view.handle_key(&key("end"));
    view.handle_key(&text_key("_"));
    assert_eq!(view.state().sysname, "desk_");
    assert!(view.state().field_error(FieldId::Sysname).is_some());
    assert_eq!(view.core().sysname, "desk", "invalid hostname must not reach the core");
    assert!(view.status().unwrap_or_default().contains("hostname"));
    view.handle_key(&key("backspace"));
    assert_eq!(view.state().sysname, "desk");
    assert!(view.state().field_error(FieldId::Sysname).is_none());
    for _ in 0..4 {
        view.handle_key(&key("backspace"));
    }
    assert_eq!(view.state().sysname, "");
    assert!(view.state().field_error(FieldId::Sysname).is_some());
    for ch in "node01".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().sysname, "node01");
    assert!(view.state().field_error(FieldId::Sysname).is_none());
    assert_eq!(view.core().sysname, "node01");
    view.build_scene();
    assert!(view.painted_text().contains("node01"));
    assert!(view.nix_preview().join("\n").contains("node01"));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);

    // Cursor movement and delete inside a field.
    view.focus_control(&Control::Field(FieldId::Domain));
    view.handle_key(&key("end"));
    view.handle_key(&text_key("x"));
    assert_eq!(view.state().domain, "glenda.r9x");
    view.handle_key(&key("left"));
    view.handle_key(&key("delete"));
    assert_eq!(view.state().domain, "glenda.r9");
    view.handle_key(&key("backspace"));
    assert_eq!(view.state().domain, "glenda.r");

    // Focus traversal cycles controls (fields, choices, footer buttons).
    let before = view.focused_control();
    assert!(view.handle_key(&key("tab")) == GuiAction::Changed);
    let after = view.focused_control();
    assert_ne!(before, after);
    assert!(matches!(after, Some(Control::Choice(_)) | Some(Control::Field(_))));

    // Topology choice cycles and updates core/preset.
    view.focus_control(&Control::Choice(ChoiceId::Topology));
    view.handle_key(&key("space"));
    assert_eq!(view.state().topology, TopologyChoice::CompanySeedDa);
    assert_eq!(view.core().topology, TopologyChoice::CompanySeedDa);
    view.handle_key(&key("space"));
    assert_eq!(view.state().topology, TopologyChoice::JoinExistingDomain);
    assert!(view.state().field_error(FieldId::Endpoint).is_none());
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::Endpoint))).is_some());
    assert!(
        view.hit_rect(&HitTarget::Control(Control::Choice(ChoiceId::EnrollmentMethod))).is_some()
    );
}

#[test]
fn gui_masks_secrets_and_never_leaks_into_scene_status_or_preview() {
    let mut core = new_core("secret-gui");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::UserNetwork);
    assert!(view.focus_control(&Control::Field(FieldId::Password)));
    let password = "hunter2-ultra-secret";
    for ch in password.chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().field_visible(FieldId::Password), "*".repeat(password.len()));
    assert_eq!(view.state().password.expose_secret(), password);
    view.focus_control(&Control::Field(FieldId::PasswordConfirm));
    for ch in password.chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    // Secret field errors use labels only, never the typed text.
    let _ = view.handle_key(&key("backspace"));
    assert!(view.status().unwrap_or_default().contains("password") || view.status().is_none());
    view.handle_key(&text_key(&password.chars().last().unwrap().to_string()));
    let mut scene_text = String::new();
    for page in Page::ALL {
        // Commit needs a user/uid; check all pages as the flow stands.
        navigate(&mut view, page);
        let _scene = view.build_scene();
        scene_text.push_str(&view.painted_text());
    }
    assert!(scene_text.contains(&"*".repeat(password.len())));
    assert!(!scene_text.contains(password), "secret appeared in painted scene text");
    assert_eq!(view.status().unwrap_or_default().contains(password), false);
    assert!(!view.nix_preview().join("\n").contains(password));
    assert!(!view.hardware_preview().join("\n").contains(password));
    assert!(!format!("{:?}", view.build_scene()).contains(password));
    assert!(!format!("{:?}", view.state().password).contains(password));
    assert!(!format!("{}", view.state().password).contains(password));
}

#[test]
fn gui_mouse_click_hit_testing_and_pointer_packet_toggle_controls() {
    let mut core = new_core("mouse");
    let mut view = InstGui::new(&mut core, 1180, 760);
    let probe = StubNetworkProbe {
        wifi: vec![WifiNetwork {
            ssid: "cafe".to_owned(),
            security: WifiSecurity::Wpa2,
            signal: 90,
        }],
        connectivity: Some(ConnectivityStatus {
            address: ProbeState::Ok,
            gateway: ProbeState::Ok,
            dns: ProbeState::Ok,
            package_source: ProbeState::Ok,
            detail: "connected".to_owned(),
        }),
        message: String::new(),
    };
    view.set_network_probe(Box::new(probe));
    navigate(&mut view, Page::UserNetwork);
    // Click the Scan Wi-Fi button and select the discovered network row.
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::WifiScan)));
    assert_eq!(view.state().wifi_networks.len(), 1);
    assert_eq!(view.state().wifi_networks[0].ssid, "cafe");
    assert!(view.focus_control(&Control::List(ListId::Wifi)));
    click_target(&mut view, HitTarget::ListRow(ListId::Wifi, 0));
    assert_eq!(view.state().selected_wifi, Some(0));
    assert_eq!(view.state().wifi_ssid, "cafe");
    assert_eq!(view.state().wifi_security, WifiSecurity::Wpa2);
    // Click connectivity and check status via hit-testing.
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::CheckConnectivity)));
    assert_eq!(view.state().connectivity.address, ProbeState::Ok);
    assert!(view.status().unwrap_or_default().contains("address OK"));
    view.build_scene();
    assert!(view.painted_text().contains("address OK"));

    // Raw /dev/mouse packet translated through r9-gpui EventLoop toggles the
    // DHCPv4 checkbox (mouse down on checkbox hit rect).
    assert!(view.focus_control(&Control::Checkbox(CheckboxId::NicDhcp4)));
    let rect = view.hit_rect(&HitTarget::Control(Control::Checkbox(CheckboxId::NicDhcp4))).unwrap();
    let center = Point::new((rect.min.x + rect.max.x) / 2, (rect.min.y + rect.max.y) / 2);
    let mut input = EventLoop::new();
    let before = view.state().nics[0].dhcp_v4;
    let down = MouseEvent { xy: center, buttons: BUTTON_1, msec: 100, resized: false };
    let actions = view.handle_mouse_packet(&mut input, down);
    assert!(actions.contains(&GuiAction::Changed));
    assert_ne!(view.state().nics[0].dhcp_v4, before);
    let up = MouseEvent { xy: center, buttons: 0, msec: 120, resized: false };
    let _ = view.handle_mouse_packet(&mut input, up);
    // Static IPv4 mode is togglable and live-validates the address fields.
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::NicStatic)));
    assert!(view.state().nics[0].static_mode);
    assert!(view.state().field_error(FieldId::StaticAddress).is_some());
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::NicStatic)));
    assert!(!view.state().nics[0].static_mode);

    // Sidebar hit-testing navigates steps directly.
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

#[test]
fn gui_service_roster_package_provenance_dependency_dialog_cascade_and_cancel() {
    let mut core = new_core("deps");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Services);
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("service catalog"));
    assert!(painted.contains("desktop"));
    assert!(painted.contains("x86_64/aarch64"));
    assert!(painted.contains("rio + vdbar"));
    assert!(painted.contains("cpusrv"));

    navigate(&mut view, Page::Packages);
    view.focus_control(&Control::List(ListId::Packages));
    let cpusrv_index = view
        .state()
        .catalog
        .packages
        .iter()
        .position(|package| package.id == "cpusrv")
        .expect("cpusrv package");
    view.set_cursor(cpusrv_index);
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("required by: cpusrv"), "{painted}");
    assert!(painted.contains("inherited"), "{painted}");
    assert!(painted.contains("r9pkgs"), "{painted}");

    // Deselecting a required program opens the exact warning dialog.
    view.handle_key(&key("space"));
    let message = view.pending_dialog_message().expect("dialog").to_owned();
    assert_eq!(message, "Deselecting this program also deselects services cpusrv. Continue?");
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("Dependency warning"));
    assert!(painted.contains("Continue"));
    assert!(painted.contains("Cancel"));

    // Cancel preserves the service and package.
    click_target(&mut view, HitTarget::DialogCancel);
    assert!(view.pending_dialog_message().is_none());
    assert!(view.state().selection.is_service_enabled("cpusrv"));
    assert!(view.state().selection.effective_packages(&view.state().catalog).contains("cpusrv"));
    assert!(!view.status().unwrap_or_default().contains("cascaded"));

    // Trigger again and Continue: package and dependent service are removed.
    view.handle_key(&key("space"));
    assert!(view.pending_dialog_message().is_some());
    click_target(&mut view, HitTarget::DialogContinue);
    assert!(view.pending_dialog_message().is_none());
    assert!(!view.state().selection.is_service_enabled("cpusrv"));
    assert!(!view.state().selection.effective_packages(&view.state().catalog).contains("cpusrv"));
    assert!(!view.core().roles.cpu);
    assert!(view.status().unwrap_or_default().contains("cpusrv"));
    assert!(view.state().validate_dependencies().is_ok());
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);
}

#[test]
fn gui_desktop_controls_validate_edit_review_changed_values_and_reset() {
    let mut core = new_core("desktop-gui");
    let mut view = InstGui::new(&mut core, 1180, 760);
    navigate(&mut view, Page::Desktop);
    view.focus_control(&Control::List(ListId::Desktop));
    let controls = view.state().desktop_controls();
    let shadow_index =
        controls.iter().position(|control| control.path == "effects.dropShadow.enable").unwrap();
    view.set_cursor(shadow_index);
    view.handle_key(&key("space"));
    assert!(view.state().desktop_raw.shadow_enable);
    let changes = view.state().changed_desktop_leaves();
    assert!(changes.iter().any(|change| change.path == "effects.dropShadow.enable"));
    assert!(view.core().config_nix_buf.contains("dropShadow"), "{}", view.core().config_nix_buf);
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);

    // Scalar edit through the GUI: invalid intermediate text is reported live.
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
    assert_eq!(view.state().desktop_raw.shadow_color, "#000000");
    view.handle_key(&key("escape"));
    assert!(view.state().desktop_edit.is_none());
    assert_eq!(view.page(), Page::Desktop, "escape cancels edit before quitting");
    // New valid value applies and previews.
    view.handle_key(&key("enter"));
    assert!(view.state().desktop_edit.is_some());
    for _ in 0.."#000000".len() {
        view.handle_key(&key("backspace"));
    }
    for ch in "#112233".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    view.handle_key(&key("enter"));
    assert_eq!(view.state().desktop_raw.shadow_color, "#112233");
    assert!(view.state().changed_desktop_leaves().iter().any(|change| {
        change.path == "effects.dropShadow.color" && change.new_value == "#112233"
    }));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);

    navigate(&mut view, Page::Review);
    view.build_scene();
    let painted = view.painted_text();
    let summary = view.state().summary_lines(view.core()).join("\n");
    assert!(summary.contains("effects.dropShadow.color"), "{summary}");
    assert!(summary.contains("#112233"), "{summary}");
    assert!(painted.contains("effects.dropShadow.color"), "{painted}");
    assert!(painted.contains("#112233"), "{painted}");
    assert!(painted.contains("configuration.nix"));
    assert!(painted.contains("hardware.nix"));
    assert!(painted.contains("gen-0000"));
    assert!(painted.contains("gen-0001"));
    assert!(painted.contains("storage:"));
    assert!(view.nix_preview().join("\n").contains("#112233"));
    assert!(!view.hardware_preview().is_empty());
    assert!(view.hardware_preview()[0].contains("hardware.nix"));

    // Reset desktop returns changed values to empty.
    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::ResetDesktop)));
    assert!(view.state().changed_desktop_leaves().is_empty());
    assert!(!view.state().desktop_raw.shadow_enable);
    assert_eq!(view.state().desktop_raw.shadow_color, "#000000");
}

struct MockEditor {
    apps: Vec<EditorApp>,
    events: Rc<RefCell<Vec<String>>>,
    windows: Vec<EditorWindowView>,
}

impl MockEditor {
    fn new(apps: Vec<EditorApp>, events: Rc<RefCell<Vec<String>>>) -> Self {
        let windows = vec![EditorWindowView {
            id: 1,
            label: "mock-window".to_owned(),
            command: apps
                .first()
                .map(|app| app.command.clone())
                .unwrap_or_else(|| "acme".to_owned()),
            x: 20,
            y: 30,
            width: 320,
            height: 200,
            workspace: 0,
            focused: true,
            selected: true,
        }];
        Self { apps, events, windows }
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

    fn handle_key(&mut self, key: EditorKey) -> EditorResult {
        self.events.borrow_mut().push(format!("key:{key:?}"));
        if key == EditorKey::WorkspaceNext {
            self.windows[0].workspace += 1;
            return EditorResult { changed: true, warnings: Vec::new() };
        }
        EditorResult::default()
    }

    fn pointer_down(&mut self, x: i64, y: i64) -> EditorResult {
        self.events.borrow_mut().push(format!("down:{x},{y}"));
        self.windows[0].x = x;
        self.windows[0].y = y;
        EditorResult { changed: true, warnings: Vec::new() }
    }

    fn pointer_move(&mut self, x: i64, y: i64) -> EditorResult {
        self.events.borrow_mut().push(format!("move:{x},{y}"));
        EditorResult::default()
    }

    fn pointer_up(&mut self, x: i64, y: i64) -> EditorResult {
        self.events.borrow_mut().push(format!("up:{x},{y}"));
        EditorResult::default()
    }

    fn startup_windows(&self) -> Vec<StartupWindow> {
        vec![StartupWindow {
            command: self
                .apps
                .first()
                .map(|app| app.command.clone())
                .unwrap_or_else(|| "acme".to_owned()),
            x: GeometryValue::Text("25%".to_owned()),
            y: GeometryValue::Text("30%".to_owned()),
            width: GeometryValue::Text("50%".to_owned()),
            height: GeometryValue::Text("40%".to_owned()),
            label: Some("acme".to_owned()),
            workspace: 3,
        }]
    }
}

#[test]
fn gui_positions_button_opens_injected_editor_and_saves_or_cancels() {
    let mut core = new_core("positions");
    let mut view = InstGui::new(&mut core, 1180, 760);
    let events = Rc::new(RefCell::new(Vec::new()));
    let factory_events = events.clone();
    let factory: inst::widget::editor::PositionsEditorFactory =
        Rc::new(move |apps, _windows| Box::new(MockEditor::new(apps, factory_events.clone())));
    view.set_positions_factory(factory);
    navigate(&mut view, Page::AutoStart);
    assert!(view.state().selected_autostart_apps().is_empty());
    view.focus_control(&Control::List(ListId::AutoStart));
    view.set_cursor(0); // acme
    view.handle_key(&key("space"));
    assert!(view.state().selected_autostart_apps().iter().any(|app| app.id == "acme"));

    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    view.build_scene();
    let painted = view.painted_text();
    assert!(painted.contains("Mock rio positions"), "{painted}");
    assert!(painted.contains("mock-window"), "{painted}");
    assert!(painted.contains("1280x720"), "{painted}");

    // Pointer canvas click and drag forward to the injected editor.
    let canvas_rect = view.hit_rect(&HitTarget::EditorCanvas).unwrap();
    let cx = (canvas_rect.min.x + canvas_rect.max.x) / 2;
    let cy = (canvas_rect.min.y + canvas_rect.max.y) / 2;
    view.handle_mouse_down(&r9_gpui::MouseDownEvent {
        button: r9_gpui::MouseButton::Left,
        position: r9_gpui::Point::new(r9_gpui::px(cx as f32), r9_gpui::px(cy as f32)),
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    });
    view.handle_mouse_move(&r9_gpui::MouseMoveEvent {
        position: r9_gpui::Point::new(r9_gpui::px((cx + 10) as f32), r9_gpui::px((cy + 5) as f32)),
        pressed_button: Some(r9_gpui::MouseButton::Left),
        modifiers: Default::default(),
    });
    view.handle_mouse_up(&r9_gpui::MouseUpEvent {
        button: r9_gpui::MouseButton::Left,
        position: r9_gpui::Point::new(r9_gpui::px((cx + 10) as f32), r9_gpui::px((cy + 5) as f32)),
        modifiers: Default::default(),
        click_count: 1,
    });
    let log = events.borrow().join(";");
    assert!(log.contains("down:"), "{log}");
    assert!(log.contains("move:"), "{log}");
    assert!(log.contains("up:"), "{log}");

    click_target(&mut view, HitTarget::EditorCancel);
    assert!(!view.editor_active());
    assert!(view.status().unwrap_or_default().contains("cancelled"));

    click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Positions)));
    assert!(view.editor_active());
    click_target(&mut view, HitTarget::EditorSave);
    assert!(!view.editor_active());
    assert_eq!(view.state().startup_windows[0].workspace, 3);
    assert!(view.status().unwrap_or_default().contains("positions saved"));
    assert!(view.core().last_validation.is_ok(), "{:?}", view.core().last_validation);
    assert!(core.config_nix_buf.contains("startupWindows"));
}

#[test]
fn gui_destructive_confirmation_requires_checkbox_erase_on_reentry_and_validates() {
    let mut core = new_core("commit-reentry");
    let mut view = InstGui::with_reentry(&mut core, 1180, 760, true);
    fill_valid_user(&mut view);
    navigate(&mut view, Page::Identity);
    view.build_scene();
    let identity_text = view.painted_text();
    assert!(identity_text.contains("Reinstall warning"), "{identity_text}");
    assert!(identity_text.contains("ERASE"), "{identity_text}");
    navigate(&mut view, Page::Commit);
    assert!(view.state().reentry);

    // Apply without checkbox or ERASE is blocked with clear status.
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(view.status().unwrap_or_default().contains("authorization"));
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::DestructiveAck)));
    assert!(view.state().confirm_checkbox);
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(view.status().unwrap_or_default().contains("ERASE"));

    // Type the exact phrase in the focused field, then apply.
    assert!(view.focus_control(&Control::Field(FieldId::ErasePhrase)));
    for ch in "ERASE".chars() {
        view.handle_key(&text_key(&ch.to_string()));
    }
    assert_eq!(view.state().erase_phrase, "ERASE");
    view.build_scene();
    assert!(view.painted_text().contains("ERASE"));
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::Commit
    );
    let auth = view.commit_authorization().expect("authorization");
    assert!(auth.factory_reset);
    assert!(auth.destructive);
    assert!(auth.reentry);
    assert!(auth.checkbox);
    assert_eq!(auth.phrase.as_deref(), Some("ERASE"));
    assert!(view.status().unwrap_or_default().contains("ERASE"));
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
    assert!(view.hit_rect(&HitTarget::Control(Control::Field(FieldId::ErasePhrase))).is_some());

    // Fresh installs still require the explicit checkbox but not ERASE.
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
    let auth = view.commit_authorization().expect("authorization");
    assert!(auth.factory_reset);
    assert!(!auth.reentry);
    assert_eq_phrase_none(&auth);

    // Validation errors block commit and are shown clearly.
    let mut core = new_core("commit-invalid");
    core.on_user_edited_config_nix("{ this is not nix".to_owned());
    let mut view = InstGui::new(&mut core, 1180, 760);
    fill_valid_user(&mut view);
    navigate(&mut view, Page::Commit);
    click_target(&mut view, HitTarget::Control(Control::Checkbox(CheckboxId::DestructiveAck)));
    assert_eq!(
        click_target(&mut view, HitTarget::Control(Control::Button(ButtonId::Apply))),
        GuiAction::None
    );
    assert!(view.status().unwrap_or_default().contains("validation failed"));
    assert!(matches!(view.apply_phase(), inst::widget::flow::ApplyPhase::Failed(_)));
}

fn assert_eq_phrase_none(auth: &inst::gui::CommitAuthorization) {
    assert!(auth.phrase.is_none());
}

#[test]
fn gui_quit_and_open_pages_preserve_node_and_stage_files_until_apply() {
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
    // Nothing changes on Welcome and Escape quits without writing stage files.
    assert_eq!(view.handle_key(&key("escape")), GuiAction::Quit);
    assert_eq!(view.core().config_nix_buf, config_before);
    assert_eq!(view.core().hardware_nix_buf, hardware_before);
    assert_eq!(view.core().sysname, sysname_before);
    assert_eq!(view.core().domain, domain_before);
    assert_eq!(view.core().last_validation, validation_before);
    assert!(!stage_dir.exists(), "Welcome/quit must not stage files");
    drop(view);

    // Browsing other pages without committing also never mutates the node.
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
