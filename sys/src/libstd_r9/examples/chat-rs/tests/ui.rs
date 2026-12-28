//! Headless tests for the `r9-gpui` chat scene.

use std::cell::Cell;
use std::rc::Rc;

use chat_rs::ui::{ChatAction, ChatColors, ChatWorkspace, PAD, poll_theme};
use chat_rs::{MemberPerms, Message, Principal, RoomInfo, RoomMode};
use crypto::identity::Uid;
use r9_desktop_config::{
    ColorRole, DesktopFile, DesktopSettings, LaunchMeta, Preset, ResolvedDesktop, encode,
};
use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Quad, ScenePrimitive};
use r9_gpui::theme::{Theme, ThemeWatcher};
use r9_gpui::{
    Chord, KeyDownEvent, Keystroke, PresentedFrame, Presentation, PresenterError, Scene,
    ScenePresenter,
    ScrollDelta, ScrollWheelEvent, SoftwareScenePresenter, SoftwareSurface, TouchPhase,
};

fn room(name: &str, mode: RoomMode, messages: usize) -> RoomInfo {
    RoomInfo {
        name: name.to_owned(),
        mode,
        owner: Uid::new(1001).unwrap(),
        members: [Uid::new(1001).unwrap(), Uid::new(1002).unwrap()].into_iter().collect(),
        messages,
    }
}

fn message(id: u64, sender: &str, uid: u64, body: &str) -> Message {
    Message {
        id,
        room: String::from("lobby"),
        uid: Uid::new(uid).unwrap(),
        sender: sender.to_owned(),
        timestamp: id,
        body: body.to_owned(),
    }
}

fn workspace() -> ChatWorkspace {
    let mut ui = ChatWorkspace::new(Principal::native(Uid::new(1001).unwrap()), 1024, 720);
    ui.set_rooms(vec![room("lobby", RoomMode::Public, 2), room("pair_ab", RoomMode::Private, 0)]);
    ui.set_transcript(
        "lobby",
        vec![
            message(1, "curly", 1002, "first message"),
            message(2, "larry", 1001, "second message\nwith two lines"),
        ],
    );
    ui
}

fn theme_for(preset: Preset) -> Theme {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    Theme::from_desktop(&settings)
}

fn cfg_bytes(preset: Preset) -> Vec<u8> {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    encode(&DesktopFile {
        launch: LaunchMeta {
            vdbar: false,
            workspaces: 1,
            autolaunch: Vec::new(),
            startup_windows: Vec::new(),
        },
        settings,
        legacy: false,
    })
    .unwrap()
}

fn quads_at(scene: &Scene, bounds: Rectangle) -> Vec<Quad> {
    scene
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            ScenePrimitive::Quad(quad) if quad.bounds == bounds => Some(quad.clone()),
            _ => None,
        })
        .collect()
}

fn find_quad(scene: &Scene, bounds: Rectangle) -> Quad {
    quads_at(scene, bounds).into_iter().next().unwrap_or_else(|| panic!("no quad at {bounds:?}"))
}

fn last_quad(scene: &Scene, bounds: Rectangle) -> Quad {
    quads_at(scene, bounds).into_iter().last().unwrap_or_else(|| panic!("no quad at {bounds:?}"))
}

fn assert_theme_scene(theme: Theme) {
    let mut ui = workspace();
    ui.set_theme(theme.clone());
    let layout = ui.layout();
    let colors = ChatColors::from_theme(&theme);
    let scene = ui.build_scene();

    assert_eq!(find_quad(&scene, layout.sidebar).background, colors.sidebar_bg);
    assert_eq!(find_quad(&scene, layout.header).background, colors.panel_bg);
    assert_eq!(find_quad(&scene, layout.transcript).background, colors.bg);
    assert_eq!(find_quad(&scene, layout.compose).background, colors.panel_bg);
    let divider =
        Rectangle::from_coords(chat_rs::SIDEBAR_W - 1, 0, chat_rs::SIDEBAR_W + 1, ui.height);
    assert_eq!(find_quad(&scene, divider).background, colors.border);

    for (index, row) in layout.room_rows.iter().enumerate() {
        let quad = find_quad(&scene, *row);
        if index == ui.active {
            assert_eq!(quad.background, colors.card_self);
            assert_eq!(quad.border, colors.accent);
        } else {
            assert_eq!(quad.background, colors.sidebar_bg);
            assert_eq!(quad.border, colors.border);
        }
        assert_eq!(quad.border_widths, [theme.border_width as f32; 4]);
        assert_eq!(quad.corner_radii, [theme.menu_item_corner_radius as f32; 4]);
    }

    for row in &layout.message_rows {
        let message = &ui.active_messages()[row.index];
        let quad = find_quad(&scene, row.rect);
        if ui.local_user.uid() == Some(message.uid) {
            assert_eq!(quad.background, colors.card_self);
            assert_eq!(quad.border, colors.accent);
        } else {
            assert_eq!(quad.background, colors.card_other);
            assert_eq!(quad.border, colors.border);
        }
        assert_eq!(quad.border_widths, [theme.border_width as f32; 4]);
        assert_eq!(quad.corner_radii, [theme.menu_item_corner_radius as f32; 4]);
    }

    let input_rect = Rectangle::from_coords(
        layout.compose.min.x + PAD,
        layout.compose.min.y + 10,
        layout.compose.max.x - 92,
        layout.compose.max.y - 10,
    );
    assert_eq!(find_quad(&scene, input_rect).background, colors.input_bg);
    let track = find_quad(&scene, layout.scrollbar);
    assert_eq!(track.background, colors.panel_bg);
    assert_eq!(track.corner_radii, [theme.scrollbar_track_corner_radius as f32; 4]);
    let thumb = last_quad(&scene, layout.scroll_thumb);
    assert_eq!(thumb.background, colors.accent);
    assert_eq!(thumb.corner_radii, [theme.scrollbar_thumb_corner_radius as f32; 4]);
}

#[test]
fn classic_theme_maps_roles_and_derived_tints() {
    let theme = Theme::classic();
    let colors = ChatColors::from_theme(&theme);
    assert_eq!(colors.bg, theme.color(ColorRole::WindowBg));
    assert_eq!(colors.sidebar_bg, theme.color(ColorRole::TitleBg));
    assert_eq!(colors.panel_bg, theme.color(ColorRole::MenuBg));
    assert_eq!(colors.card_other, theme.color(ColorRole::MenuItemBg));
    assert_eq!(colors.card_self, theme.color(ColorRole::SelectionBg));
    assert_eq!(colors.accent, theme.color(ColorRole::FocusBorder));
    assert_eq!(colors.muted, theme.color(ColorRole::TitleIdle));
    assert_eq!(colors.text, theme.color(ColorRole::WindowFg));
    assert_eq!(colors.border, theme.color(ColorRole::IdleBorder));
    assert_eq!(colors.danger, Color(0xF3B7_B7FF));
    assert_eq!(colors.danger_text, Color(0x0000_00FF));
    assert_eq!(colors.input_bg, Color(0xF0FC_FCFF));
    assert_theme_scene(theme);
}

#[test]
fn dark_and_light_themes_color_the_scene() {
    for preset in [Preset::Dark, Preset::Light] {
        let theme = theme_for(preset);
        assert_ne!(theme, Theme::classic());
        let colors = ChatColors::from_theme(&theme);
        assert_eq!(colors.bg, theme.color(ColorRole::WindowBg));
        assert_eq!(colors.sidebar_bg, theme.color(ColorRole::TitleBg));
        assert_eq!(colors.panel_bg, theme.color(ColorRole::MenuBg));
        assert_eq!(colors.card_other, theme.color(ColorRole::MenuItemBg));
        assert_eq!(colors.card_self, theme.color(ColorRole::SelectionBg));
        assert_eq!(colors.accent, theme.color(ColorRole::FocusBorder));
        assert_eq!(colors.muted, theme.color(ColorRole::TitleIdle));
        assert_eq!(colors.text, theme.color(ColorRole::WindowFg));
        assert_eq!(colors.border, theme.color(ColorRole::IdleBorder));
        assert_theme_scene(theme);
    }

    let dark = ChatColors::from_theme(&theme_for(Preset::Dark));
    assert_eq!(dark.danger, Color(0x6F43_43FF));
    assert_eq!(dark.danger_text, Color(0xFFFF_FFFF));
    assert_eq!(dark.input_bg, Color(0x282D_35FF));

    let light = ChatColors::from_theme(&theme_for(Preset::Light));
    assert_eq!(light.danger, Color(0xE8B7_B7FF));
    assert_eq!(light.danger_text, Color(0x0000_00FF));
    assert_eq!(light.input_bg, Color(0xF2F6_F8FF));
}

#[test]
fn switching_theme_changes_scene_colors() {
    let mut ui = workspace();
    assert_eq!(ui.theme, Theme::classic());
    let layout = ui.layout();
    let classic_scene = ui.build_scene();
    let classic_sidebar = find_quad(&classic_scene, layout.sidebar).background;

    let dark = theme_for(Preset::Dark);
    ui.set_theme(dark.clone());
    assert_eq!(ui.theme, dark);
    let dark_scene = ui.build_scene();
    let dark_sidebar = find_quad(&dark_scene, layout.sidebar).background;
    assert_ne!(dark_sidebar, classic_sidebar);
    assert_eq!(dark_sidebar, dark.color(ColorRole::TitleBg));
    assert_eq!(
        find_quad(&dark_scene, layout.transcript).background,
        dark.color(ColorRole::WindowBg)
    );

    let light = theme_for(Preset::Light);
    let ui = ChatWorkspace::new(Principal::native(Uid::new(1001).unwrap()), 1024, 720).with_theme(light.clone());
    assert_eq!(ui.theme, light);
    let light_scene = ui.build_scene();
    let light_sidebar = find_quad(&light_scene, layout.sidebar).background;
    assert_eq!(light_sidebar, light.color(ColorRole::TitleBg));
    assert_ne!(light_sidebar, dark_sidebar);
}

#[test]
fn shared_geometry_sets_row_card_and_scrollbar_radii_and_borders() {
    let theme = Theme::from_resolved(&ResolvedDesktop {
        border_width: 3,
        menu_item_corner_radius: 7,
        scrollbar_track_corner_radius: 5,
        scrollbar_thumb_corner_radius: 6,
        ..ResolvedDesktop::default()
    });
    let mut ui = workspace();
    ui.set_theme(theme);
    let layout = ui.layout();
    let scene = ui.build_scene();

    let row = find_quad(&scene, layout.room_rows[0]);
    assert_eq!(row.corner_radii, [7.0; 4]);
    assert_eq!(row.border_widths, [3.0; 4]);

    let card = find_quad(&scene, layout.message_rows[0].rect);
    assert_eq!(card.corner_radii, [7.0; 4]);
    assert_eq!(card.border_widths, [3.0; 4]);

    assert_eq!(find_quad(&scene, layout.scrollbar).corner_radii, [5.0; 4]);
    assert_eq!(last_quad(&scene, layout.scroll_thumb).corner_radii, [6.0; 4]);
}

#[test]
fn watcher_poll_switches_workspace_theme_and_redraws_only_on_change() {
    let dir = std::env::temp_dir().join(format!("chat-rs-theme-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("desktop.cfg");
    std::fs::write(&path, cfg_bytes(Preset::Dark)).unwrap();

    let mut watcher = ThemeWatcher::for_path(path.to_string_lossy().into_owned());
    let mut ui = workspace();
    let layout = ui.layout();

    assert!(poll_theme(&mut ui, &mut watcher));
    let dark = theme_for(Preset::Dark);
    assert_eq!(ui.theme, dark);
    let scene = ui.build_scene();
    assert_eq!(find_quad(&scene, layout.transcript).background, dark.color(ColorRole::WindowBg));
    assert!(!poll_theme(&mut ui, &mut watcher));

    std::fs::write(&path, cfg_bytes(Preset::Light)).unwrap();
    assert!(poll_theme(&mut ui, &mut watcher));
    let light = theme_for(Preset::Light);
    assert_eq!(ui.theme, light);
    let scene = ui.build_scene();
    assert_eq!(find_quad(&scene, layout.transcript).background, light.color(ColorRole::WindowBg));

    std::fs::write(&path, b"version=1\n").unwrap();
    assert!(!poll_theme(&mut ui, &mut watcher));
    assert_eq!(ui.theme, light);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scene_has_sidebar_header_transcript_and_compose() {
    let ui = workspace();
    let layout = ui.layout();
    assert_eq!(layout.sidebar.max.x, chat_rs::SIDEBAR_W);
    assert_eq!(layout.room_rows.len(), 2);
    assert_eq!(layout.message_rows.len(), 2);
    assert_eq!(layout.message_rows[0].index, 0);
    assert!(!layout.scroll_thumb.is_empty());

    let scene = ui.build_scene();
    assert!(scene.len() > 12);
    assert_eq!(scene.bounds, Rectangle::from_coords(0, 0, 1024, 720));
}

#[test]
fn scrolling_moves_the_visible_transcript_window() {
    let mut ui = workspace();
    ui.set_transcript(
        "lobby",
        (0..40).map(|index| message(index, "curly", 1002, "message")).collect::<Vec<_>>(),
    );
    let before = ui.layout().message_rows.first().unwrap().index;
    assert_eq!(before, 0);
    ui.scroll_by(10);
    let after = ui.layout().message_rows.first().unwrap().index;
    assert_eq!(after, 10);
    ui.handle_scroll(&ScrollWheelEvent {
        position: r9_gpui::Point::new(r9_gpui::px(10.0), r9_gpui::px(10.0)),
        delta: ScrollDelta::Lines { x: 0.0, y: -3.0 },
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
    });
    assert_eq!(ui.scroll, 7);
}

#[test]
fn keyboard_compose_and_send_clear_the_buffer() {
    let mut ui = workspace();
    for rune in "hello".chars() {
        let event = KeyDownEvent {
            keystroke: Keystroke::new(rune.to_string()),
            text: Some(rune.to_string()),
            is_held: false,
        };
        assert_eq!(ui.handle_key(&event), ChatAction::None);
    }
    assert_eq!(ui.input, "hello");
    assert_eq!(
        ui.handle_key(&KeyDownEvent {
            keystroke: Keystroke::new("enter"),
            text: Some(String::from("\n")),
            is_held: false,
        }),
        ChatAction::Send { room: String::from("lobby"), body: String::from("hello") }
    );
    assert!(ui.input.is_empty());
}

#[test]
fn tab_cycles_rooms_and_chords_copy_and_paste() {
    let mut ui = workspace();
    assert_eq!(
        ui.handle_chord(Chord::Snarf, ""),
        ChatAction::Copy(String::from("second message\nwith two lines"))
    );
    assert_eq!(
        ui.handle_key(&KeyDownEvent {
            keystroke: Keystroke::new("tab"),
            text: None,
            is_held: false,
        }),
        ChatAction::SelectRoom(String::from("pair_ab"))
    );
    assert_eq!(ui.active_room_name(), Some("pair_ab"));
    ui.handle_chord(Chord::Paste, "pasted");
    assert_eq!(ui.input, "pasted");
}

#[test]
fn denied_rooms_do_not_submit() {
    let mut ui = workspace();
    ui.mark_denied("lobby", "permission denied");
    ui.input = String::from("leak");
    assert_eq!(
        ui.handle_key(&KeyDownEvent {
            keystroke: Keystroke::new("enter"),
            text: Some(String::from("\n")),
            is_held: false,
        }),
        ChatAction::None
    );
    assert_eq!(ui.input, "leak");
}

#[test]
fn software_presenter_renders_the_scene_without_gpu_hardware() {
    #[derive(Default)]
    struct MockSurface {
        fills: Cell<usize>,
        flushed: Cell<bool>,
    }

    impl SoftwareSurface for MockSurface {
        fn fill_rect(&self, rect: Rectangle, _color: Color) -> std::io::Result<()> {
            assert!(!rect.is_empty());
            self.fills.set(self.fills.get() + 1);
            Ok(())
        }

        fn flush(&self) -> std::io::Result<()> {
            self.flushed.set(true);
            Ok(())
        }
    }

    let surface = Rc::new(MockSurface::default());
    let mut presenter =
        SoftwareScenePresenter::new(surface.clone() as Rc<dyn SoftwareSurface>, 1024, 720);
    let ui = workspace();
    let frame = ui.present(&mut presenter).unwrap();
    assert!(frame.software);
    assert!(!frame.uses_gpu());
    assert!(frame.primitives > 0);
    assert!(surface.fills.get() > 0);
    assert!(surface.flushed.get());
}

#[test]
fn a_recording_presenter_captures_scene_batches() {
    struct Recorder {
        scenes: Vec<Scene>,
        resized: Option<(u32, u32)>,
    }

    impl ScenePresenter for Recorder {
        fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
            self.resized = Some((width, height));
            Ok(())
        }

        fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
            self.scenes.push(scene.clone());
            let width = scene.bounds.dx().max(1) as u32;
            let height = scene.bounds.dy().max(1) as u32;
            Ok(PresentedFrame {
                presentation: Presentation::SoftwareFrame { width, height },
                width,
                height,
                fence: None,
                software: true,
                primitives: scene.len(),
                draw_calls: scene.len(),
                atlas_uploads: 0,
            })
        }

        fn uses_gpu(&self) -> bool {
            false
        }
    }

    let mut recorder = Recorder { scenes: Vec::new(), resized: None };
    let ui = workspace();
    let frame = ui.present(&mut recorder).unwrap();
    assert_eq!(recorder.resized, Some((1024, 720)));
    assert_eq!(recorder.scenes.len(), 1);
    assert_eq!(frame.primitives, recorder.scenes[0].len());
}

#[test]
fn member_rights_render_as_stable_words() {
    assert_eq!(ChatWorkspace::member_rights(MemberPerms::BOTH), "both");
    assert_eq!(ChatWorkspace::member_rights(MemberPerms::READ), "read");
    assert_eq!(ChatWorkspace::member_rights(MemberPerms::POST), "post");
}
