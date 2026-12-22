use bar::{
    BarTheme, DesktopKind, DesktopSlot, MenuCommand, PagerModel, Placement, PollPolicy,
    build_context_menu, hit_tile, merge_discovered_remotes, parse_args, parse_vdesk_map,
    parse_vdesk_table, placement_rect, project_outline, render_pager, tile_rects,
};
use r9_desktop_config::Preset;
use r9_draw::Rectangle;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn cli_parses_placement_and_width() {
    let opts = parse_args(&args(&[])).unwrap();
    assert_eq!(opts.placement, None);
    assert!(!opts.bottom_bar);
    assert_eq!(opts.width, None);

    let opts = parse_args(&args(&["-b", "-w", "320"])).unwrap();
    assert!(opts.bottom_bar);
    assert_eq!(opts.placement, Some(Placement::Bottom));
    assert_eq!(opts.width, Some(320));

    let opts = parse_args(&args(&["-p", "tl"])).unwrap();
    assert_eq!(opts.placement, Some(Placement::Tl));
    assert!(parse_args(&args(&["-p", "bad"])).is_err());
    assert!(parse_args(&args(&["-w", "0"])).is_err());
}

#[test]
fn adaptive_poll_backs_off_when_idle_and_resets_on_change() {
    let mut policy = PollPolicy::default();
    assert_eq!(policy.interval_ms(), 250);
    policy.idle();
    assert_eq!(policy.interval_ms(), 500);
    policy.idle();
    assert_eq!(policy.interval_ms(), 1_000);
    policy.idle();
    assert_eq!(policy.interval_ms(), 2_000);
    policy.idle();
    assert_eq!(policy.interval_ms(), 2_000, "idle cadence is capped");
    policy.changed();
    assert_eq!(policy.interval_ms(), 250);

    let clamped = PollPolicy::new(0, 1);
    assert_eq!(clamped.fast_ms, 1);
    assert_eq!(clamped.interval_ms(), 1);
}

#[test]
fn parses_vdesk_table_and_remote_slots_and_window_outlines() {
    let table = "\
1 local * 2 - desk1
2 local - 1 - desk2
3 remote - 3 /n/dom/alpha/srv/rio.glenda.9 alpha
";
    let mut slots = parse_vdesk_table(table);
    assert_eq!(slots.len(), 3);
    assert!(slots[0].active);
    assert_eq!(slots[0].kind, DesktopKind::Local);
    assert_eq!(slots[2].kind, DesktopKind::RemoteConnected);
    assert_eq!(slots[2].label, "alpha");

    merge_discovered_remotes(
        &mut slots,
        &[
            ("/srv/rio.glenda.5".into(), "glenda.5".into()),
            ("/n/dom/beta/srv/rio.glenda.7".into(), "beta".into()),
        ],
        Some("/srv/rio.glenda.5"),
    );
    assert_eq!(slots.len(), 4);
    assert_eq!(slots[3].kind, DesktopKind::RemoteDiscovered);
    assert_eq!(slots[3].label, "beta");

    let map = parse_vdesk_map(
        "\
screen 1280 720
win 1 1 0 96 1280 720 1
win 2 2 100 100 600 400 0
",
    );
    assert_eq!((map.screen_w, map.screen_h), (1280, 720));
    assert_eq!(map.windows.len(), 2);
    assert!(map.windows[0].focused);
    assert_eq!(map.windows[1].vdesk_id, 2);
}

#[test]
fn context_menu_allows_adding_and_removing_when_safe() {
    let single = PagerModel {
        slots: vec![DesktopSlot {
            id: Some(1),
            kind: DesktopKind::Local,
            active: true,
            window_count: 1,
            target: "-".into(),
            label: "desk1".into(),
        }],
        map: Default::default(),
    };
    let menu = build_context_menu(&single, Some(0));
    assert_eq!(menu.labels, vec!["new desktop", "exit"]);

    let multi = PagerModel {
        slots: vec![
            single.slots[0].clone(),
            DesktopSlot {
                id: Some(2),
                kind: DesktopKind::Local,
                active: false,
                window_count: 2,
                target: "-".into(),
                label: "desk2".into(),
            },
        ],
        map: Default::default(),
    };
    let menu = build_context_menu(&multi, Some(1));
    assert_eq!(menu.labels, vec!["new desktop", "remove desk2", "exit"]);
    assert_eq!(menu.actions[1], MenuCommand::RemoveDesktop { id: 2, remote: false });
}

#[test]
fn theme_tracks_light_and_dark_presets_and_renders_window_outlines_only() {
    let light = BarTheme::preset(Preset::Plan9Classic);
    let dark = BarTheme::preset(Preset::Dark);
    assert_ne!(light.bg, dark.bg);
    assert!(light.bg[0] > 180, "classic light bar should not be dark: {:?}", light.bg);

    let model = PagerModel {
        slots: vec![
            DesktopSlot {
                id: Some(1),
                kind: DesktopKind::Local,
                active: true,
                window_count: 1,
                target: "-".into(),
                label: "desk1".into(),
            },
            DesktopSlot {
                id: Some(2),
                kind: DesktopKind::Local,
                active: false,
                window_count: 1,
                target: "-".into(),
                label: "desk2".into(),
            },
        ],
        map: parse_vdesk_map("screen 1000 1000\nwin 1 1 100 100 900 900 1\nwin 2 2 200 200 800 800 0\n"),
    };

    let rects = tile_rects(2, 200, 60);
    assert_eq!(rects.len(), 2);
    assert_eq!(rects[0].dx(), rects[0].dy(), "desktop tiles should be square");
    assert_eq!(hit_tile(2, 200, 60, rects[1].min.x + 4, rects[1].min.y + 4), Some(1));

    let pixels = render_pager(&model, 200, 60, &light);
    assert_eq!(pixels.len(), 200 * 60 * 4);
    // Miniature outline projects cleanly inside the tile interior, leaving the interior unfilled.
    let inner = Rectangle::from_coords(rects[1].min.x + 3, rects[1].min.y + 3, rects[1].max.x - 3, rects[1].max.y - 3);
    let outline = project_outline(Rectangle::from_coords(200, 200, 800, 800), 1000, 1000, inner);
    let cx = (outline.min.x + outline.max.x) / 2;
    let cy = (outline.min.y + outline.max.y) / 2;
    let center_off = (cy as usize * 200 + cx as usize) * 4;
    assert_eq!(&pixels[center_off..center_off + 4], &light.slot_bg, "window interior must remain unfilled");
    let edge_off = (outline.min.y as usize * 200 + cx as usize) * 4;
    assert_eq!(&pixels[edge_off..edge_off + 4], &light.win_outline, "window outline edge must be drawn");

    let screen = Rectangle::from_coords(0, 0, 1280, 720);
    let bottom = placement_rect(Placement::Bottom, screen, 200, 56);
    assert_eq!(bottom, Rectangle::from_coords(0, 664, 1280, 720));
}
