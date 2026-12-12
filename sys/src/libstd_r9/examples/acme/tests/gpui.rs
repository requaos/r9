//! Host tests for the `r9-gpui` acme scene and 3-button routing.

use std::cell::Cell;
use std::rc::Rc;

use acme::gpui_view::{
    AcmeChordOutcome, AcmeGpuiView, BODY_BG, SCROLL_THUMB, SCROLL_TRACK, SELECTION,
};
use acme::{AcmeFs, RuneRange};
use r9_draw::{Color, Rectangle};
use r9_gpui::scene::ScenePrimitive;
use r9_gpui::{Chord, ChordEvent, Point, SoftwareScenePresenter, SoftwareSurface, px};

fn filesystem() -> (AcmeFs, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 900, 600));
    let id = fs.alloc_window("", "hello world\nsecond line\nthird line\n", None);
    (fs, id)
}

fn chord(chord: Chord, point: Point<r9_gpui::Pixels>) -> ChordEvent {
    ChordEvent { chord, position: point, msec: 1 }
}

#[test]
fn scene_draws_columns_tags_bodies_scrollbars_and_selection() {
    let (mut fs, id) = filesystem();
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let scene = view.build_scene(&fs);
    assert!(scene.len() > 6);
    let mut selection_quads = 0;
    let mut scroll_tracks = 0;
    let mut scroll_thumbs = 0;
    let mut body = 0;
    for primitive in scene.primitives() {
        if let ScenePrimitive::Quad(quad) = primitive {
            selection_quads += usize::from(quad.background == SELECTION);
            scroll_tracks += usize::from(quad.background == SCROLL_TRACK);
            scroll_thumbs += usize::from(quad.background == SCROLL_THUMB);
            body += usize::from(quad.background == BODY_BG);
        }
    }
    assert_eq!(selection_quads, 1);
    assert_eq!(scroll_tracks, 1);
    assert_eq!(scroll_thumbs, 1);
    assert_eq!(body, 1);
}

#[test]
fn one_two_cuts_the_selection_to_snarf() {
    let (mut fs, id) = filesystem();
    let point = fs.layout.pane(id).unwrap().body_rect.min.add(r9_draw::Point::new(20, 8));
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(
        &mut fs,
        &chord(Chord::Snarf, Point::new(px(point.x as f32), px(point.y as f32))),
    );
    assert_eq!(
        outcome,
        AcmeChordOutcome::Cut { win: id, range: RuneRange::new(0, 5), text: String::from("hello") }
    );
    assert_eq!(fs.docs[&id].body.as_str(), " world\nsecond line\nthird line\n");
    assert_eq!(fs.snarf, b"hello");
    assert!(fs.docs[&id].dirty);
}

#[test]
fn one_three_pastes_snarf_over_the_selection() {
    let (mut fs, id) = filesystem();
    fs.snarf = b"HELLO".to_vec();
    let point = fs.layout.pane(id).unwrap().body_rect.min.add(r9_draw::Point::new(20, 8));
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(
        &mut fs,
        &chord(Chord::Paste, Point::new(px(point.x as f32), px(point.y as f32))),
    );
    assert_eq!(
        outcome,
        AcmeChordOutcome::Pasted {
            win: id,
            range: RuneRange::new(0, 5),
            text: String::from("HELLO")
        }
    );
    assert_eq!(fs.docs[&id].body.as_str(), "HELLO world\nsecond line\nthird line\n");
}

#[test]
fn button_two_executes_a_selected_tag_command() {
    let (mut fs, id) = filesystem();
    fs.docs.get_mut(&id).unwrap().body = acme::TextBuf::from_text("Snarf");
    fs.layout.set_pane_text(id, "Snarf");
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let point = fs.layout.pane(id).unwrap().body_rect.min.add(r9_draw::Point::new(20, 8));
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(
        &mut fs,
        &chord(Chord::Exec, Point::new(px(point.x as f32), px(point.y as f32))),
    );
    assert_eq!(outcome, AcmeChordOutcome::Executed { win: id, command: String::from("Snarf") });
    assert_eq!(fs.snarf, b"Snarf");
    assert!(!fs.docs[&id].events.is_empty());
}

#[test]
fn button_three_plumbs_the_word_under_the_pointer() {
    let (mut fs, id) = filesystem();
    let tag = fs.layout.pane(id).unwrap().tag_rect;
    let point = r9_draw::Point::new(tag.min.x + 40, tag.min.y + 8);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(
        &mut fs,
        &chord(Chord::Plumb, Point::new(px(point.x as f32), px(point.y as f32))),
    );
    match outcome {
        AcmeChordOutcome::Plumbed { win, token } => {
            assert_eq!(win, id);
            assert!(!token.is_empty());
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
}

#[test]
fn scroll_position_moves_the_visible_line_window() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 900, 600));
    let text = (0..200).map(|line| format!("line {line}\n")).collect::<String>();
    let id = fs.alloc_window("", &text, None);
    assert!(fs.layout.scroll_to(id, 40));
    assert_eq!(fs.layout.pane(id).unwrap().scroll_line, 40);
    assert!(fs.layout.visible_lines(id) > 0);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let scene = view.build_scene(&fs);
    assert!(!scene.is_empty());
}

#[test]
fn presenter_renders_the_scene_without_gpu_hardware() {
    #[derive(Default)]
    struct Surface {
        fills: Cell<usize>,
    }

    impl SoftwareSurface for Surface {
        fn fill_rect(&self, rect: Rectangle, _color: Color) -> std::io::Result<()> {
            assert!(!rect.is_empty());
            self.fills.set(self.fills.get() + 1);
            Ok(())
        }

        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let (fs, _id) = filesystem();
    let surface = Rc::new(Surface::default());
    let mut presenter =
        SoftwareScenePresenter::new(surface.clone() as Rc<dyn SoftwareSurface>, 900, 600);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let frame = view.present(&fs, &mut presenter).unwrap();
    assert!(frame.software);
    assert!(frame.primitives > 0);
    assert!(surface.fills.get() > 0);
}
