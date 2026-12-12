//! Headless tests for the `r9-gpui` chat scene.

use std::cell::Cell;
use std::rc::Rc;

use chat_rs::ui::{ChatAction, ChatWorkspace};
use chat_rs::{MemberPerms, Message, Principal, RoomInfo, RoomMode};
use r9_draw::{Color, Rectangle};
use r9_gpui::{
    Chord, KeyDownEvent, Keystroke, PresentedFrame, PresenterError, Scene, ScenePresenter,
    ScrollDelta, ScrollWheelEvent, SoftwareScenePresenter, SoftwareSurface, TouchPhase,
};

fn room(name: &str, mode: RoomMode, messages: usize) -> RoomInfo {
    RoomInfo {
        name: name.to_owned(),
        mode,
        owner: 1001,
        members: [1001, 1002].into_iter().collect(),
        messages,
    }
}

fn message(id: u64, sender: &str, uid: u32, body: &str) -> Message {
    Message {
        id,
        room: String::from("lobby"),
        uid,
        sender: sender.to_owned(),
        timestamp: id,
        body: body.to_owned(),
    }
}

fn workspace() -> ChatWorkspace {
    let mut ui = ChatWorkspace::new(Principal::native(1001), 1024, 720);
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
            Ok(PresentedFrame {
                gpu_res_id: None,
                width: scene.bounds.dx().max(1) as u32,
                height: scene.bounds.dy().max(1) as u32,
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
