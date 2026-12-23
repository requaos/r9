use inst::layout_editor::{
    DEFAULT_RESOLUTION_INDEX, EditResult, GeometryMode, InteractionMode, LayoutConfig,
    LayoutEditor, LayoutError, LayoutKey, LayoutRect, MAX_WINDOWS, RESOLUTION_PRESETS, StartupApp,
    WARNING_CLAMPED_TO_BOUNDS, WARNING_MIN_SIZE_ENFORCED, WARNING_NO_FOCUSED_WINDOW,
    WARNING_UNKNOWN_RESOLUTION, WARNING_WINDOW_NOT_FOUND, WindowId, normalize_label,
    resolve_startup_rect,
};
use r9_nixcfg::r9_desktop_config::{
    DesktopFile, DesktopSettings, GeometryValue, LaunchMeta, StartupWindow, decode, encode,
    validate_startup_windows,
};

fn app(index: usize) -> StartupApp {
    StartupApp::new(format!("app-{index}"), format!("App {index}"), format!("run-app-{index}"))
}

fn editor_with_apps(count: usize) -> (LayoutEditor, Vec<WindowId>) {
    let mut editor = LayoutEditor::new();
    let mut ids = Vec::new();
    for index in 0..count {
        ids.push(editor.add_app(app(index)).unwrap());
    }
    (editor, ids)
}

fn assert_usable_at(rect: LayoutRect, width: i64, height: i64) {
    assert!(rect.x >= 0, "{rect:?} on {width}x{height}");
    assert!(rect.y >= 0, "{rect:?} on {width}x{height}");
    assert!(rect.width >= 1, "{rect:?} on {width}x{height}");
    assert!(rect.height >= 1, "{rect:?} on {width}x{height}");
    assert!(rect.right() <= width, "{rect:?} on {width}x{height}");
    assert!(rect.bottom() <= height, "{rect:?} on {width}x{height}");
}

fn desktop_file(windows: Vec<StartupWindow>) -> DesktopFile {
    DesktopFile {
        launch: LaunchMeta {
            vdbar: true,
            workspaces: 4,
            autolaunch: Vec::new(),
            startup_windows: windows,
        },
        settings: DesktopSettings::default(),
        legacy: false,
    }
}

#[test]
fn resolution_presets_cover_common_screens_and_aspect_ratios() {
    let ids: Vec<&str> = RESOLUTION_PRESETS.iter().map(|preset| preset.id).collect();
    assert_eq!(ids, ["1280x800", "1920x1080", "2560x1440", "3840x2160", "1080x1920", "800x1280"]);
    for (id, width, height) in [
        ("1280x800", 1280, 800),
        ("1920x1080", 1920, 1080),
        ("2560x1440", 2560, 1440),
        ("3840x2160", 3840, 2160),
        ("1080x1920", 1080, 1920),
        ("800x1280", 800, 1280),
    ] {
        let preset = RESOLUTION_PRESETS.iter().find(|preset| preset.id == id).unwrap();
        assert_eq!((preset.width, preset.height), (width, height));
        assert_eq!(preset.aspect_ratio().0 * height, preset.aspect_ratio().1 * width);
    }
    assert_eq!(RESOLUTION_PRESETS[1].aspect_ratio(), (16, 9));
    assert_eq!(RESOLUTION_PRESETS[4].aspect_ratio(), (9, 16));
    assert!(RESOLUTION_PRESETS[4].is_portrait());
    assert!(!RESOLUTION_PRESETS[0].is_portrait());
    assert_eq!(RESOLUTION_PRESETS[0].label, "1280 x 800 (16:10)");

    let mut editor = LayoutEditor::new();
    assert_eq!(editor.resolution_index(), DEFAULT_RESOLUTION_INDEX);
    assert_eq!(editor.resolution().id, "1920x1080");
    assert_eq!((editor.canvas_width(), editor.canvas_height()), (1920, 1080));
    assert_eq!(editor.aspect_ratio(), (16, 9));

    let result = editor.set_resolution_id("3840x2160");
    assert!(result.changed);
    assert!(result.warnings.is_empty());
    assert_eq!(editor.resolution().width, 3840);
    assert_eq!(editor.resolution().height, 2160);

    let same = editor.set_resolution_index(editor.resolution_index());
    assert!(!same.changed);
    let unknown = editor.set_resolution_id("bogus");
    assert!(!unknown.changed);
    assert_eq!(unknown.warnings, vec![WARNING_UNKNOWN_RESOLUTION.to_owned()]);
    let out_of_range = editor.set_resolution_index(999);
    assert!(!out_of_range.changed);
    assert_eq!(out_of_range.warnings, vec![WARNING_UNKNOWN_RESOLUTION.to_owned()]);

    let cycled = editor.cycle_resolution();
    assert!(cycled.changed);
    assert_eq!(editor.resolution().id, "1080x1920");
    assert!(editor.resolution().is_portrait());
    assert_eq!(LayoutEditor::resolution_presets().len(), 6);
}

#[test]
fn add_app_creates_pure_dummy_window_with_name_label_and_command() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(StartupApp::new("acme", "Acme Editor", "acme -a")).unwrap();
    assert_eq!(editor.windows().len(), 1);
    assert_eq!(editor.focused(), Some(id));
    assert_eq!(editor.selected(), Some(id));
    assert_eq!(editor.z_order(), &[id]);

    let window = editor.window(id).unwrap();
    assert_eq!(window.id, id);
    assert_eq!(window.app_id, "acme");
    assert_eq!(window.label, "Acme Editor");
    assert_eq!(window.command, "acme -a");
    assert_eq!(window.workspace, 0);
    assert_usable_at(window.rect, editor.canvas_width(), editor.canvas_height());

    let second = editor.add_app(StartupApp::new("stats", "System Stats", "stats -i 2")).unwrap();
    assert_ne!(second, id);
    assert_eq!(editor.focused(), Some(second));
    let labels: Vec<&str> = editor.windows().iter().map(|window| window.label.as_str()).collect();
    assert_eq!(labels, ["Acme Editor", "System Stats"]);

    let result = editor.select_window(id);
    assert!(result.changed);
    assert_eq!(result.focus, Some(id));
    assert_eq!(editor.focused_window().unwrap().app_id, "acme");
    let same = editor.select_window(id);
    assert!(!same.changed);

    let missing = editor.select_window(WindowId(9999));
    assert!(!missing.changed);
    assert_eq!(missing.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
}

#[test]
fn invalid_apps_and_limits_are_rejected() {
    let mut editor = LayoutEditor::new();
    assert_eq!(editor.add_app(StartupApp::new("", "Name", "cmd")), Err(LayoutError::InvalidAppId));
    assert_eq!(
        editor.add_app(StartupApp::new("a\nb", "Name", "cmd")),
        Err(LayoutError::InvalidAppId)
    );
    let long_command = "x".repeat(257);
    for command in ["", "a\tb", "a\nb", "a\x7fb", long_command.as_str()] {
        assert_eq!(
            editor.add_app(StartupApp::new("app", "Name", command)),
            Err(LayoutError::InvalidCommand),
            "{command:?}"
        );
    }
    let id = editor.add_app(StartupApp::new("dup", "Name", "x".repeat(256))).unwrap();
    assert_eq!(editor.window(id).unwrap().command.len(), 256);
    assert_eq!(
        editor.add_app(StartupApp::new("dup", "Other", "cmd")),
        Err(LayoutError::DuplicateAppId { app_id: "dup".into() })
    );
    assert_eq!(editor.windows().len(), 1);

    let mut full = LayoutEditor::new();
    for index in 0..MAX_WINDOWS {
        full.add_app(app(index)).unwrap();
    }
    assert_eq!(full.windows().len(), MAX_WINDOWS);
    assert_eq!(
        full.add_app(app(MAX_WINDOWS_PLUS_ONE)),
        Err(LayoutError::TooManyWindows { max: MAX_WINDOWS })
    );
    assert_eq!(full.windows().len(), MAX_WINDOWS);
    full.validate().unwrap();

    let config = LayoutConfig { max_windows: 2, ..LayoutConfig::default() };
    let mut small = LayoutEditor::with_config(config);
    small.add_app(app(0)).unwrap();
    small.add_app(app(1)).unwrap();
    assert_eq!(small.add_app(app(2)), Err(LayoutError::TooManyWindows { max: 2 }));

    let sanitized =
        LayoutEditor::with_config(LayoutConfig { max_windows: 999, ..LayoutConfig::default() });
    assert_eq!(sanitized.config().max_windows, MAX_WINDOWS);
    assert_eq!(
        LayoutEditor::with_config(LayoutConfig {
            grid_width: 0,
            grid_height: -4,
            keyboard_step: 0,
            min_window_width: 0,
            min_window_height: 0,
            max_windows: 0,
            default_width_percent: 0,
            default_height_percent: 0,
            default_margin: -10,
            default_cascade: -1,
            resize_grip: 9999,
            workspace_count: 999,
            snap_to_grid: true,
        })
        .config(),
        &LayoutConfig {
            grid_width: 1,
            grid_height: 1,
            keyboard_step: 1,
            min_window_width: 1,
            min_window_height: 1,
            max_windows: 1,
            default_width_percent: 1,
            default_height_percent: 1,
            default_margin: 0,
            default_cascade: 0,
            resize_grip: 256,
            workspace_count: 64,
            snap_to_grid: true,
        }
    );
}

const MAX_WINDOWS_PLUS_ONE: usize = MAX_WINDOWS + 1;

#[test]
fn labels_are_normalized_to_schema_safe_text() {
    assert_eq!(normalize_label("  Acme\n\tEditor  ", "fallback"), "Acme Editor");
    assert_eq!(normalize_label("a\x00b\x7fc", "fallback"), "a b c");
    assert_eq!(normalize_label("   \n\t", " app-id "), "app-id");
    assert_eq!(normalize_label("", ""), "window");

    let long = "a".repeat(100);
    assert_eq!(normalize_label(&long, "fallback").len(), 64);
    let multibyte = "é".repeat(40);
    let normalized = normalize_label(&multibyte, "fallback");
    assert!(normalized.len() <= 64);
    assert!(normalized.is_char_boundary(normalized.len()));
    assert_eq!(normalized.chars().count(), 32);

    let trailing = format!("{} x", "a".repeat(63));
    assert_eq!(normalize_label(&trailing, "fallback"), "a".repeat(63));

    let mut editor = LayoutEditor::new();
    let id =
        editor.add_app(StartupApp::new("weird", "  Multi\nLine\tApp\x7f  ", "run multi")).unwrap();
    assert_eq!(editor.window(id).unwrap().label, "Multi Line App");

    let fallback_id =
        editor.add_app(StartupApp::new("fallback-app", " \n\t ", "run fallback")).unwrap();
    assert_eq!(editor.window(fallback_id).unwrap().label, "fallback-app");

    let long_id = editor.add_app(StartupApp::new("long", "é".repeat(80), "run long")).unwrap();
    let label = &editor.window(long_id).unwrap().label;
    assert!(label.len() <= 64);
    assert!(!label.chars().any(char::is_control));
    editor.validate().unwrap();
}

#[test]
fn default_geometry_is_deterministic_usable_and_reacts_to_screen_size() {
    let (editor_a, _) = editor_with_apps(6);
    let (editor_b, _) = editor_with_apps(6);
    let rects_a: Vec<LayoutRect> = editor_a.windows().iter().map(|window| window.rect).collect();
    let rects_b: Vec<LayoutRect> = editor_b.windows().iter().map(|window| window.rect).collect();
    assert_eq!(rects_a, rects_b);
    assert_eq!(editor_a.startup_windows(), editor_b.startup_windows());
    assert_eq!(rects_a[0], LayoutRect::new(24, 24, 768, 378));
    assert_ne!(rects_a[0], rects_a[1]);
    assert!(rects_a.windows(2).all(|pair| pair[0] != pair[1]));
    for rect in &rects_a {
        assert_usable_at(*rect, 1920, 1080);
        assert!(rect.width >= 160 && rect.height >= 100);
    }

    let (many, _) = editor_with_apps(MAX_WINDOWS);
    for window in many.windows() {
        assert_usable_at(window.rect, many.canvas_width(), many.canvas_height());
        assert!(window.rect.width >= 160 && window.rect.height >= 100);
    }
    many.validate().unwrap();

    let windows = editor_a.startup_windows_checked().unwrap();
    assert_eq!(windows.len(), 6);
    validate_startup_windows(&windows).unwrap();
    for window in &windows {
        assert!(matches!(window.x, GeometryValue::Text(ref text) if text.ends_with('%')));
        assert!(matches!(window.y, GeometryValue::Text(ref text) if text.ends_with('%')));
        assert!(matches!(window.width, GeometryValue::Text(ref text) if text.ends_with('%')));
        assert!(matches!(window.height, GeometryValue::Text(ref text) if text.ends_with('%')));
        assert!(window.label.is_some());
        assert_eq!(window.workspace, 0);
    }
    assert_eq!(windows[0].command, "run-app-0");
    assert_eq!(windows[0].label.as_deref(), Some("App 0"));
}

#[test]
fn normalized_layout_resolves_in_bounds_at_every_preview() {
    let (mut editor, ids) = editor_with_apps(5);
    editor.move_window(ids[0], 100, 60);
    editor.resize_window(ids[0], 65, 25);
    editor.place_window(ids[1], LayoutRect::new(1300, 720, 420, 300));
    editor.place_window(ids[2], LayoutRect::new(40, 620, 260, 380));
    let windows = editor.startup_windows_checked().unwrap();
    validate_startup_windows(&windows).unwrap();

    for preset in RESOLUTION_PRESETS {
        for window in &windows {
            let rect = preset.resolve_rect(window);
            assert_usable_at(rect, preset.width, preset.height);
            assert!(rect.width >= preset.width / 100);
            assert!(rect.height >= preset.height / 100);
            assert_eq!(rect, resolve_startup_rect(preset.width, preset.height, window));
        }
    }
}

#[test]
fn resolution_switch_scales_layout_and_keeps_normalized_emission_stable() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(app(0)).unwrap();
    editor.place_window(id, LayoutRect::new(0, 0, 960, 540));
    let baseline = editor.startup_windows();
    assert_eq!(baseline[0].x, GeometryValue::Text("0%".into()));
    assert_eq!(baseline[0].y, GeometryValue::Text("0%".into()));
    assert_eq!(baseline[0].width, GeometryValue::Text("50%".into()));
    assert_eq!(baseline[0].height, GeometryValue::Text("50%".into()));

    for preset in RESOLUTION_PRESETS {
        let result = editor.set_resolution_id(preset.id);
        assert_eq!(result.warnings, Vec::<String>::new(), "{}", preset.id);
        let window = editor.window(id).unwrap();
        assert_usable_at(window.rect, preset.width, preset.height);
        assert_eq!(editor.startup_windows(), baseline, "{}", preset.id);
        for window in &editor.startup_windows() {
            let rect = preset.resolve_rect(window);
            assert_usable_at(rect, preset.width, preset.height);
            assert_eq!(rect, LayoutRect::new(0, 0, preset.width / 2, preset.height / 2));
        }
    }
}

#[test]
fn default_layout_resolves_on_portrait_and_large_screens() {
    let (mut editor, ids) = editor_with_apps(4);
    editor.place_window(ids[0], LayoutRect::new(24, 24, 768, 378));
    for preset in RESOLUTION_PRESETS {
        editor.set_resolution_id(preset.id);
        assert_eq!(editor.resolution(), preset);
        for window in editor.windows() {
            assert_usable_at(window.rect, preset.width, preset.height);
        }
        let windows = editor.startup_windows_checked().unwrap();
        validate_startup_windows(&windows).unwrap();
        for window in &windows {
            let rect = preset.resolve_rect(window);
            assert_usable_at(rect, preset.width, preset.height);
            assert!(rect.width >= preset.width / 100);
            assert!(rect.height >= preset.height / 100);
        }
    }
}

#[test]
fn pointer_move_drag_snaps_and_clamps() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(app(0)).unwrap();
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(24, 24, 768, 378));

    let down = editor.pointer_down(408, 213);
    assert!(!down.changed);
    assert_eq!(down.focus, Some(id));
    assert!(editor.is_dragging());
    let moved = editor.pointer_move(428, 233);
    assert!(moved.changed);
    assert_eq!(moved.focus, Some(id));
    assert!(moved.warnings.is_empty());
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(44, 44, 768, 378));
    let up = editor.pointer_up(428, 233);
    assert!(!up.changed);
    assert!(!editor.is_dragging());

    editor.pointer_down(408 + 20, 213 + 20);
    let clamped_low = editor.pointer_move(-5000, -5000);
    assert!(clamped_low.changed);
    assert!(clamped_low.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS));
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 768, 378));
    editor.pointer_up(0, 0);

    editor.pointer_down(384, 189);
    let clamped_high = editor.pointer_move(5000, 5000);
    assert!(clamped_high.changed);
    assert!(clamped_high.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS));
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(1152, 702, 768, 378));
    editor.pointer_up(1919, 1079);

    let mut snapped = LayoutEditor::new();
    let snap_id = snapped.add_app(app(0)).unwrap();
    let toggle = snapped.toggle_grid_snap();
    assert!(toggle.changed);
    assert!(snapped.grid_snap());
    snapped.pointer_down(408, 213);
    let snap_move = snapped.pointer_move(413, 210);
    assert!(snap_move.changed);
    assert_eq!(snapped.window(snap_id).unwrap().rect, LayoutRect::new(32, 16, 768, 378));
    snapped.pointer_up(413, 210);

    let cleared = snapped.pointer_down(1, 1);
    assert!(cleared.changed);
    assert_eq!(cleared.focus, None);
    assert!(snapped.focused().is_none());
    snapped.pointer_up(1, 1);
}

#[test]
fn pointer_resize_supports_edges_grips_minimum_and_bounds() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(app(0)).unwrap();
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(24, 24, 768, 378));

    editor.pointer_down(791, 401);
    let grown = editor.pointer_move(851, 441);
    assert!(grown.changed);
    assert!(grown.warnings.is_empty());
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(24, 24, 828, 418));
    editor.pointer_up(851, 441);

    let rect = editor.window(id).unwrap().rect;
    editor.pointer_down(rect.right() - 1, rect.bottom() - 1);
    let shrunk = editor.pointer_move(0, 0);
    assert!(shrunk.changed);
    assert!(shrunk.warnings.iter().any(|warning| warning == WARNING_MIN_SIZE_ENFORCED));
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(24, 24, 160, 100));
    editor.pointer_up(0, 0);

    editor.place_window(id, LayoutRect::new(24, 24, 768, 378));
    editor.pointer_down(24, 24);
    let left_top = editor.pointer_move(34, 34);
    assert!(left_top.changed);
    assert!(left_top.warnings.is_empty());
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(34, 34, 758, 368));
    editor.pointer_up(34, 34);

    editor.place_window(id, LayoutRect::new(24, 24, 768, 378));
    editor.pointer_down(791, 200);
    let right_clamped = editor.pointer_move(5000, 200);
    assert!(right_clamped.changed);
    assert_eq!(right_clamped.warnings, vec![WARNING_CLAMPED_TO_BOUNDS.to_owned()]);
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(24, 24, 1896, 378));
    editor.pointer_up(5000, 200);

    editor.place_window(id, LayoutRect::new(24, 24, 768, 378));
    editor.pointer_down(24, 200);
    let left_clamped = editor.pointer_move(-5000, 200);
    assert!(left_clamped.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS));
    assert_eq!(editor.window(id).unwrap().rect.x, 0);
    assert_eq!(editor.window(id).unwrap().rect.right(), 792);
    editor.pointer_up(-5000, 200);

    let mut snapped = LayoutEditor::new();
    let snap_id = snapped.add_app(app(0)).unwrap();
    snapped.set_grid_snap(true);
    snapped.pointer_down(791, 401);
    let snap_resize = snapped.pointer_move(801, 412);
    assert!(snap_resize.changed);
    assert_eq!(snapped.window(snap_id).unwrap().rect, LayoutRect::new(24, 24, 776, 392));
    snapped.pointer_up(801, 412);
}

#[test]
fn keyboard_focus_move_resize_snap_workspace_and_delete() {
    let (mut editor, ids) = editor_with_apps(3);
    assert_eq!(editor.focused(), Some(ids[2]));
    let tab = editor.handle_key(LayoutKey::Tab);
    assert!(tab.changed);
    assert_eq!(tab.focus, Some(ids[0]));
    assert_eq!(editor.handle_key(LayoutKey::Tab).focus, Some(ids[1]));
    assert_eq!(editor.handle_key(LayoutKey::BackTab).focus, Some(ids[0]));
    assert_eq!(editor.handle_key(LayoutKey::BackTab).focus, Some(ids[2]));

    editor.select_window(ids[0]);
    let start = editor.window(ids[0]).unwrap().rect;
    let right = editor.handle_key(LayoutKey::Right);
    assert!(right.changed);
    assert_eq!(
        editor.window(ids[0]).unwrap().rect,
        LayoutRect::new(start.x + 16, start.y, start.width, start.height)
    );
    let down = editor.handle_key(LayoutKey::Down);
    assert!(down.changed);
    assert_eq!(
        editor.window(ids[0]).unwrap().rect,
        LayoutRect::new(start.x + 16, start.y + 16, start.width, start.height)
    );
    editor.handle_key(LayoutKey::Left);
    editor.handle_key(LayoutKey::Up);
    assert_eq!(editor.window(ids[0]).unwrap().rect, start);

    let resize_mode = editor.handle_key(LayoutKey::ToggleResizeMode);
    assert!(resize_mode.changed);
    assert_eq!(editor.interaction_mode(), InteractionMode::Resize);
    let grown_right = editor.handle_key(LayoutKey::Right);
    assert!(grown_right.changed);
    assert_eq!(
        editor.window(ids[0]).unwrap().rect,
        LayoutRect::new(start.x, start.y, start.width + 16, start.height)
    );
    let grown_down = editor.handle_key(LayoutKey::Down);
    assert!(grown_down.changed);
    assert_eq!(editor.window(ids[0]).unwrap().rect.height, start.height + 16);
    editor.handle_key(LayoutKey::Up);
    editor.handle_key(LayoutKey::Left);
    assert_eq!(editor.window(ids[0]).unwrap().rect, start);

    for _ in 0..200 {
        let result = editor.handle_key(LayoutKey::Left);
        if result.warnings.iter().any(|warning| warning == WARNING_MIN_SIZE_ENFORCED) {
            break;
        }
    }
    assert_eq!(editor.window(ids[0]).unwrap().rect.width, 160);
    for _ in 0..200 {
        let result = editor.handle_key(LayoutKey::Up);
        if result.warnings.iter().any(|warning| warning == WARNING_MIN_SIZE_ENFORCED) {
            break;
        }
    }
    assert_eq!(editor.window(ids[0]).unwrap().rect.height, 100);
    for _ in 0..300 {
        let result = editor.handle_key(LayoutKey::Right);
        if result.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS) {
            break;
        }
    }
    assert_eq!(editor.window(ids[0]).unwrap().rect.width, 1920 - start.x);
    assert!(editor.handle_key(LayoutKey::Left).changed);

    let mode_back = editor.toggle_resize_mode();
    assert!(mode_back.changed);
    assert_eq!(editor.interaction_mode(), InteractionMode::Move);

    let snap_before = editor.grid_snap();
    let snap_toggle = editor.handle_key(LayoutKey::ToggleGridSnap);
    assert!(snap_toggle.changed);
    assert_eq!(editor.grid_snap(), !snap_before);

    editor.select_window(ids[0]);
    let workspace_next = editor.handle_key(LayoutKey::WorkspaceNext);
    assert!(workspace_next.changed);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 1);
    editor.handle_key(LayoutKey::WorkspaceNext);
    editor.handle_key(LayoutKey::WorkspaceNext);
    editor.handle_key(LayoutKey::WorkspaceNext);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 4);
    editor.handle_key(LayoutKey::WorkspaceNext);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 0);
    let workspace_prev = editor.handle_key(LayoutKey::WorkspacePrev);
    assert!(workspace_prev.changed);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 4);

    let deleted = editor.handle_key(LayoutKey::Delete);
    assert!(deleted.changed);
    assert!(editor.window(ids[0]).is_none());
    assert_eq!(deleted.focus, Some(ids[1]));
    assert_eq!(editor.windows().len(), 2);

    let empty = LayoutEditor::new();
    let mut no_focus = empty;
    let arrow = no_focus.handle_key(LayoutKey::Right);
    assert!(!arrow.changed);
    assert_eq!(arrow.warnings, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]);
    assert_eq!(no_focus.nudge_focused(1, 1).warnings, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]);
    assert_eq!(no_focus.resize_focused(1, 1).warnings, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]);
    assert_eq!(
        no_focus.handle_key(LayoutKey::Raise).warnings,
        vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]
    );
    assert_eq!(
        no_focus.handle_key(LayoutKey::Lower).warnings,
        vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]
    );
    assert_eq!(
        no_focus.handle_key(LayoutKey::WorkspaceNext).warnings,
        vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]
    );
    assert_eq!(
        no_focus.handle_key(LayoutKey::Delete).warnings,
        vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]
    );
}

#[test]
fn z_order_raise_lower_cycle_and_hit_testing() {
    let (mut editor, ids) = editor_with_apps(3);
    assert_eq!(editor.z_order(), &[ids[0], ids[1], ids[2]]);
    let rect0 = editor.window(ids[0]).unwrap().rect;
    let rect1 = editor.window(ids[1]).unwrap().rect;
    let overlap = (rect0.x.max(rect1.x) + 10, rect0.y.max(rect1.y) + 10);

    editor.pointer_down(overlap.0, overlap.1);
    assert_eq!(editor.focused(), Some(ids[1]));
    editor.pointer_up(overlap.0, overlap.1);

    let raised = editor.raise_window(ids[0]);
    assert!(raised.changed);
    assert_eq!(editor.z_order(), &[ids[1], ids[2], ids[0]]);
    assert!(!editor.raise_window(ids[0]).changed);

    editor.pointer_down(overlap.0, overlap.1);
    assert_eq!(editor.focused(), Some(ids[0]));
    editor.pointer_up(overlap.0, overlap.1);

    let lowered = editor.lower_window(ids[0]);
    assert!(lowered.changed);
    assert_eq!(editor.z_order(), &[ids[0], ids[1], ids[2]]);
    assert!(!editor.lower_window(ids[0]).changed);

    let cycled = editor.cycle_z_order();
    assert!(cycled.changed);
    assert_eq!(editor.z_order(), &[ids[1], ids[2], ids[0]]);
    assert!(editor.handle_key(LayoutKey::CycleZOrder).changed);
    assert_eq!(editor.z_order(), &[ids[2], ids[0], ids[1]]);

    editor.select_window(ids[2]);
    let key_raise = editor.handle_key(LayoutKey::Raise);
    assert!(key_raise.changed);
    assert_eq!(editor.z_order(), &[ids[0], ids[1], ids[2]]);
    let key_lower = editor.handle_key(LayoutKey::Lower);
    assert!(key_lower.changed);
    assert_eq!(editor.z_order(), &[ids[2], ids[0], ids[1]]);

    let missing = editor.raise_window(WindowId(4242));
    assert!(!missing.changed);
    assert_eq!(missing.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
    assert_eq!(
        editor.lower_window(WindowId(4242)).warnings,
        vec![WARNING_WINDOW_NOT_FOUND.to_owned()]
    );

    let mut single = LayoutEditor::new();
    single.add_app(app(0)).unwrap();
    assert!(!single.cycle_z_order().changed);
}

#[test]
fn workspace_assignment_validates_and_emits() {
    let (mut editor, ids) = editor_with_apps(3);
    assert!(!editor.set_workspace(ids[0], 0).unwrap().changed);
    assert!(editor.set_workspace(ids[0], 2).unwrap().changed);
    assert!(editor.set_workspace(ids[1], 64).unwrap().changed);
    assert!(!editor.set_workspace(ids[2], 0).unwrap().changed);
    assert_eq!(
        editor.set_workspace(ids[0], -1),
        Err(LayoutError::InvalidWorkspace { workspace: -1 })
    );
    assert_eq!(
        editor.set_workspace(ids[0], 65),
        Err(LayoutError::InvalidWorkspace { workspace: 65 })
    );
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 2);
    assert_eq!(editor.windows_in_workspace(0), vec![ids[2]]);
    assert_eq!(editor.windows_in_workspace(2), vec![ids[0]]);
    assert_eq!(editor.windows_in_workspace(64), vec![ids[1]]);

    let windows = editor.startup_windows_checked().unwrap();
    assert_eq!(windows.iter().map(|window| window.workspace).collect::<Vec<_>>(), [2, 64, 0]);
    validate_startup_windows(&windows).unwrap();

    let cycled = editor.cycle_workspace(ids[0], 1);
    assert!(cycled.changed);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 3);
    let wrapped = editor.cycle_workspace(ids[0], 2);
    assert!(wrapped.changed);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 0);
    let backwards = editor.cycle_workspace(ids[0], -2);
    assert!(backwards.changed);
    assert_eq!(editor.window(ids[0]).unwrap().workspace, 3);
    let missing = editor.cycle_workspace(WindowId(999), 1);
    assert!(!missing.changed);
    assert_eq!(missing.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
    let missing_set = editor.set_workspace(WindowId(999), 1).unwrap();
    assert!(!missing_set.changed);
    assert_eq!(missing_set.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
}

#[test]
fn normalized_emission_roundtrips_through_desktop_codec() {
    let (mut editor, ids) = editor_with_apps(4);
    editor.move_window(ids[0], 120, 80);
    editor.resize_window(ids[0], 40, 20);
    editor.set_workspace(ids[0], 2).unwrap();
    editor.set_workspace(ids[3], 64).unwrap();
    editor.place_window(ids[1], LayoutRect::new(1344, 756, 480, 270));

    let windows = editor.startup_windows_checked().unwrap();
    assert_eq!(windows.len(), editor.windows().len());
    validate_startup_windows(&windows).unwrap();
    for (window, dummy) in windows.iter().zip(editor.windows()) {
        assert_eq!(window.command, dummy.command);
        assert_eq!(window.label.as_deref(), Some(dummy.label.as_str()));
        assert_eq!(window.workspace, dummy.workspace);
        assert!(matches!(window.x, GeometryValue::Text(_)));
        assert!(matches!(window.y, GeometryValue::Text(_)));
        assert!(matches!(window.width, GeometryValue::Text(_)));
        assert!(matches!(window.height, GeometryValue::Text(_)));
    }
    assert_eq!(windows[1].x, GeometryValue::Text("70%".into()));
    assert_eq!(windows[1].y, GeometryValue::Text("70%".into()));
    assert_eq!(windows[1].width, GeometryValue::Text("25%".into()));
    assert_eq!(windows[1].height, GeometryValue::Text("25%".into()));

    let file = desktop_file(windows.clone());
    let bytes = encode(&file).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!text.contains("autolaunch="));
    assert_eq!(text.matches("startupWindow=").count(), 4);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.launch.startup_windows, windows);
    assert!(decoded.launch.autolaunch.is_empty());
    assert_eq!(encode(&decoded).unwrap(), bytes);
}

#[test]
fn pixel_mode_emits_valid_px_geometry_and_clamps_invalid_requests() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(app(0)).unwrap();
    let placed = editor.place_window(id, LayoutRect::new(100, 80, 640, 360));
    assert!(placed.changed);
    assert!(placed.warnings.is_empty());
    let normalized = editor.startup_windows_checked().unwrap();
    assert!(matches!(normalized[0].x, GeometryValue::Text(_)));

    let toggled = editor.toggle_geometry_mode();
    assert!(toggled.changed);
    assert_eq!(editor.geometry_mode(), GeometryMode::Pixels);
    let pixels = editor.startup_windows_checked().unwrap();
    assert_eq!(pixels[0].x, GeometryValue::Px(100));
    assert_eq!(pixels[0].y, GeometryValue::Px(80));
    assert_eq!(pixels[0].width, GeometryValue::Px(640));
    assert_eq!(pixels[0].height, GeometryValue::Px(360));
    validate_startup_windows(&pixels).unwrap();
    let file = desktop_file(pixels.clone());
    let bytes = encode(&file).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.contains("x=100 y=80 width=640 height=360"));
    assert_eq!(decode(&bytes).unwrap().launch.startup_windows, pixels);

    let scaled = editor.set_resolution_id("3840x2160");
    assert!(scaled.changed);
    let scaled_pixels = editor.startup_windows_checked().unwrap();
    assert_eq!(scaled_pixels[0].x, GeometryValue::Px(200));
    assert_eq!(scaled_pixels[0].y, GeometryValue::Px(160));
    assert_eq!(scaled_pixels[0].width, GeometryValue::Px(1280));
    assert_eq!(scaled_pixels[0].height, GeometryValue::Px(720));
    validate_startup_windows(&scaled_pixels).unwrap();

    let clamped = editor.place_window(id, LayoutRect::new(-50, -50, 10, 10));
    assert!(clamped.changed);
    assert!(clamped.warnings.iter().any(|warning| warning == WARNING_MIN_SIZE_ENFORCED));
    assert!(clamped.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS));
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 160, 100));

    let huge = editor.place_window(id, LayoutRect::new(99999, 99999, 99999, 99999));
    assert!(huge.changed);
    assert!(huge.warnings.iter().any(|warning| warning == WARNING_CLAMPED_TO_BOUNDS));
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 3840, 2160));
    let huge_pixels = editor.startup_windows_checked().unwrap();
    validate_startup_windows(&huge_pixels).unwrap();
    assert!(matches!(huge_pixels[0].width, GeometryValue::Px(3840)));

    let back = editor.set_geometry_mode(GeometryMode::Normalized);
    assert!(back.changed);
    assert!(!editor.set_geometry_mode(GeometryMode::Normalized).changed);
    assert!(matches!(editor.startup_windows_checked().unwrap()[0].width, GeometryValue::Text(_)));
}

#[test]
fn resolver_matches_contract_geometry_semantics() {
    let make = |x: GeometryValue, y: GeometryValue, width: GeometryValue, height: GeometryValue| {
        StartupWindow { command: "rc".into(), x, y, width, height, label: None, workspace: 0 }
    };
    let text = |value: &str| GeometryValue::Text(value.into());
    let px = |value: i64| GeometryValue::Px(value);
    let resolved_cases: [(GeometryValue, GeometryValue, GeometryValue, GeometryValue, LayoutRect);
        8] = [
        (
            text("left+10"),
            text("top+20"),
            text("50%"),
            text("50%"),
            LayoutRect::new(10, 20, 960, 540),
        ),
        (
            text("center+1"),
            text("middle-2"),
            text("50%"),
            text("50%"),
            LayoutRect::new(481, 268, 960, 540),
        ),
        (
            text("right-3"),
            text("bottom-4"),
            text("50%"),
            text("50%"),
            LayoutRect::new(957, 536, 960, 540),
        ),
        (text("100%"), text("100%"), text("50%"), text("50%"), LayoutRect::new(960, 540, 960, 540)),
        (text("left-500"), text("top-500"), px(100), px(100), LayoutRect::new(0, 0, 100, 100)),
        (
            text("right+500"),
            text("bottom+500"),
            px(100),
            px(100),
            LayoutRect::new(1820, 980, 100, 100),
        ),
        (
            text("left"),
            text("top"),
            text("full-100"),
            text("full-100"),
            LayoutRect::new(0, 0, 1820, 980),
        ),
        (
            text("right"),
            text("bottom"),
            text("full"),
            text("full"),
            LayoutRect::new(0, 0, 1920, 1080),
        ),
    ];
    for (index, (x, y, width, height, expected)) in resolved_cases.into_iter().enumerate() {
        let window = make(x, y, width, height);
        validate_startup_windows(std::slice::from_ref(&window)).unwrap();
        assert_eq!(resolve_startup_rect(1920, 1080, &window), expected, "case {index}");
        assert_eq!(RESOLUTION_PRESETS[1].resolve_rect(&window), expected, "case {index}");
        let resolved = resolve_startup_rect(1920, 1080, &window);
        assert_usable_at(resolved, 1920, 1080);
    }

    let clamped = make(px(-16384), px(16384), px(1), px(1));
    assert_eq!(resolve_startup_rect(1024, 768, &clamped), LayoutRect::new(0, 767, 1, 1));
    let oversized = make(text("left"), text("top"), px(2000), px(2000));
    assert_eq!(resolve_startup_rect(1024, 768, &oversized), LayoutRect::new(0, 0, 1024, 768));
    let tiny = make(text("0%"), text("0%"), text("1%"), text("1%"));
    assert_eq!(resolve_startup_rect(1920, 1080, &tiny), LayoutRect::new(0, 0, 19, 10));
}

#[test]
fn removing_windows_and_apps_updates_focus_and_emission() {
    let (mut editor, ids) = editor_with_apps(3);
    let removed = editor.remove_window(ids[1]);
    assert!(removed.changed);
    assert_eq!(removed.focus, Some(ids[2]));
    assert_eq!(
        editor.windows().iter().map(|window| window.id).collect::<Vec<_>>(),
        vec![ids[0], ids[2]]
    );
    assert_eq!(editor.z_order(), &[ids[0], ids[2]]);
    assert_eq!(editor.startup_windows().len(), 2);

    editor.select_window(ids[0]);
    let removed_app = editor.remove_app("app-0");
    assert!(removed_app.changed);
    assert_eq!(removed_app.focus, Some(ids[2]));
    assert_eq!(editor.windows().len(), 1);
    assert!(editor.window(ids[0]).is_none());
    assert_eq!(editor.startup_windows().len(), 1);
    assert_eq!(editor.startup_windows()[0].command, "run-app-2");

    let missing = editor.remove_app("missing");
    assert!(!missing.changed);
    assert_eq!(missing.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
    assert_eq!(
        editor.remove_window(WindowId(9999)).warnings,
        vec![WARNING_WINDOW_NOT_FOUND.to_owned()]
    );

    let readded = editor.add_app(app(0)).unwrap();
    assert_ne!(readded, ids[0]);
    assert_eq!(editor.windows().len(), 2);
    assert_eq!(editor.startup_windows().len(), 2);
    editor.validate().unwrap();
}

#[test]
fn direct_operations_validate_ids_and_clamp_geometry() {
    let mut editor = LayoutEditor::new();
    let id = editor.add_app(app(0)).unwrap();
    let missing = WindowId(777);
    for result in [
        editor.move_window(missing, 1, 1),
        editor.resize_window(missing, 1, 1),
        editor.place_window(missing, LayoutRect::new(0, 0, 200, 200)),
        editor.raise_window(missing),
        editor.lower_window(missing),
        editor.cycle_workspace(missing, 1),
    ] {
        assert!(!result.changed);
        assert_eq!(result.warnings, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
    }
    assert!(!editor.nudge_focused(0, 0).changed);

    let moved = editor.move_window(id, -9999, -9999);
    assert!(moved.changed);
    assert_eq!(moved.warnings, vec![WARNING_CLAMPED_TO_BOUNDS.to_owned()]);
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 768, 378));

    let resized = editor.resize_window(id, 99999, 99999);
    assert!(resized.changed);
    assert_eq!(resized.warnings, vec![WARNING_CLAMPED_TO_BOUNDS.to_owned()]);
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 1920, 1080));

    let shrunk = editor.resize_window(id, -99999, -99999);
    assert!(shrunk.changed);
    assert_eq!(shrunk.warnings, vec![WARNING_MIN_SIZE_ENFORCED.to_owned()]);
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(0, 0, 160, 100));

    let placed = editor.place_window(id, LayoutRect::new(5000, 5000, 10, 10));
    assert!(placed.changed);
    assert!(!placed.warnings.is_empty());
    assert_eq!(editor.window(id).unwrap().rect, LayoutRect::new(1760, 980, 160, 100));
    editor.validate().unwrap();

    let toggled = editor.toggle_resize_mode();
    assert!(toggled.changed);
    assert_eq!(editor.interaction_mode(), InteractionMode::Resize);
    let toggle_same = editor.set_interaction_mode(InteractionMode::Resize);
    assert!(!toggle_same.changed);
    let snap = editor.set_grid_snap(true);
    assert!(snap.changed);
    assert!(!editor.set_grid_snap(true).changed);
}

#[test]
fn operations_have_no_process_or_filesystem_side_effects_and_are_deterministic() {
    let marker = std::env::temp_dir()
        .join(format!("inst-layout-editor-no-side-effect-{}", std::process::id()));
    let _ = std::fs::remove_file(&marker);
    let command = format!("touch {}", marker.display());
    assert!(!command.contains('\n'));

    let run = || -> (LayoutEditor, Vec<EditResult>) {
        let mut editor = LayoutEditor::new();
        let id = editor.add_app(StartupApp::new("marker", "Marker App", &command)).unwrap();
        let results = vec![
            editor.toggle_grid_snap(),
            editor.pointer_down(300, 200),
            editor.pointer_move(340, 260),
            editor.pointer_up(340, 260),
            editor.toggle_resize_mode(),
            editor.handle_key(LayoutKey::Right),
            editor.handle_key(LayoutKey::Down),
            editor.handle_key(LayoutKey::WorkspaceNext),
            editor.handle_key(LayoutKey::Raise),
            editor.handle_key(LayoutKey::CycleZOrder),
        ];
        editor.select_window(id);
        let windows = editor.startup_windows_checked().unwrap();
        validate_startup_windows(&windows).unwrap();
        (editor, results)
    };

    let (editor_a, results_a) = run();
    let (editor_b, results_b) = run();
    assert_eq!(results_a, results_b);
    assert_eq!(editor_a, editor_b);
    assert_eq!(editor_a.startup_windows(), editor_b.startup_windows());
    assert!(!marker.exists(), "layout editor must never run the command");
    let _ = std::fs::remove_file(&marker);
}
