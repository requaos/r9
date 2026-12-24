//! Host tests for the `r9-gpui` acme scene and 3-button routing.

use std::cell::Cell;
use std::rc::Rc;

use acme::gpui_view::{AcmeChordOutcome, AcmeColors, AcmeGpuiView};
use acme::{AcmeFs, RuneRange, TextId};
use r9_desktop_config::{ColorRole, DesktopSettings, Preset};
use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Scene, ScenePrimitive};
use r9_gpui::theme::Theme;
use r9_gpui::{Chord, ChordEvent, Point, SoftwareScenePresenter, SoftwareSurface, px};

fn filesystem() -> (AcmeFs, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 900, 600));
    let id = fs.alloc_window("", "hello world\nsecond line\nthird line\n", None);
    (fs, id)
}

fn chord(chord: Chord, point: r9_draw::Point) -> ChordEvent {
    ChordEvent { chord, position: Point::new(px(point.x as f32), px(point.y as f32)), msec: 1 }
}

// Inside the body cell at `col`, `row`.
fn body_cell(fs: &AcmeFs, id: u32, col: i32, row: i32) -> r9_draw::Point {
    let (cw, lh) = fs.layout.metrics();
    fs.layout.pane(id).unwrap().body_rect.min.add(r9_draw::Point::new(col * cw + 2, row * lh + 4))
}

fn count_color(scene: &Scene, color: Color) -> usize {
    scene
        .primitives()
        .iter()
        .filter(|p| matches!(p, ScenePrimitive::Quad(q) if q.background == color))
        .count()
}

fn preset_theme(preset: Preset) -> Theme {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    Theme::from_desktop(&settings)
}

#[test]
fn scene_draws_backgrounds_scrollbar_selection_and_glyphs() {
    let (mut fs, id) = filesystem();
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let theme = Theme::classic();
    let colors = AcmeColors::from_theme(&theme);
    let scene = view.build_scene(&fs);
    assert!(count_color(&scene, colors.body_high) >= 1, "selection highlight");
    assert!(count_color(&scene, colors.body_bord) >= 2, "scroll bar and thumb edge");
    assert!(count_color(&scene, colors.body_back) >= 2, "body and thumb");
    assert!(count_color(&scene, colors.tag_back) >= 3);
    assert!(count_color(&scene, colors.text) > 40, "glyph runs");
}

#[test]
fn acme_colors_map_shared_theme_roles() {
    let theme = Theme::classic();
    let colors = AcmeColors::from_theme(&theme);
    assert_eq!(colors.tag_back, theme.color(ColorRole::MenuBg));
    assert_eq!(colors.tag_high, theme.color(ColorRole::SelectionBg));
    assert_eq!(colors.tag_bord, theme.color(ColorRole::IdleBorder));
    assert_eq!(colors.body_back, theme.color(ColorRole::WindowBg));
    assert_eq!(colors.body_high, theme.color(ColorRole::SelectionBg));
    assert_eq!(colors.body_bord, theme.color(ColorRole::FocusBorder));
    assert_eq!(colors.text, theme.color(ColorRole::WindowFg));
    assert_eq!(colors.mod_button, theme.color(ColorRole::TitleFocused));
    assert_eq!(colors.col_button, theme.color(ColorRole::TitleBg));
    assert_eq!(colors.border, theme.color(ColorRole::IdleBorder));
    assert_eq!(colors.column_back, theme.color(ColorRole::WindowBgUnfocused));
}

#[test]
fn scene_colors_follow_dark_and_light_themes() {
    let classic = AcmeColors::from_theme(&Theme::classic());
    for preset in [Preset::Dark, Preset::Light] {
        let theme = preset_theme(preset);
        let colors = AcmeColors::from_theme(&theme);
        assert_eq!(colors.body_back, theme.color(ColorRole::WindowBg));
        assert_eq!(colors.body_high, theme.color(ColorRole::SelectionBg));
        assert_eq!(colors.text, theme.color(ColorRole::WindowFg));
        if preset == Preset::Dark {
            assert_ne!(colors.body_back, classic.body_back, "dark body differs from classic");
        }

        let (mut fs, id) = filesystem();
        fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
        let view = AcmeGpuiView::with_theme(fs.layout.screen(), theme);
        let scene = view.build_scene(&fs);
        assert!(count_color(&scene, colors.body_high) >= 1);
        assert!(count_color(&scene, colors.body_bord) >= 2);
        assert!(count_color(&scene, colors.body_back) >= 2);
        assert!(count_color(&scene, colors.tag_back) >= 3);
        assert!(count_color(&scene, colors.text) > 40);
    }
}

#[test]
fn one_two_cuts_the_selection_to_snarf() {
    let (mut fs, id) = filesystem();
    let point = body_cell(&fs, id, 1, 0);
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(&mut fs, &chord(Chord::Snarf, point));
    assert_eq!(
        outcome,
        AcmeChordOutcome::Cut {
            text: TextId::Body(id),
            range: RuneRange::new(0, 5),
            snarf: String::from("hello")
        }
    );
    assert_eq!(fs.docs[&id].body.as_str(), " world\nsecond line\nthird line\n");
    assert_eq!(fs.snarf, b"hello");
    assert!(fs.docs[&id].dirty);
}

#[test]
fn one_three_pastes_snarf_over_the_selection() {
    let (mut fs, id) = filesystem();
    fs.snarf = b"HELLO".to_vec();
    let point = body_cell(&fs, id, 1, 0);
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 5);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(&mut fs, &chord(Chord::Paste, point));
    assert_eq!(
        outcome,
        AcmeChordOutcome::Pasted {
            text: TextId::Body(id),
            range: RuneRange::new(0, 5),
            snarf: String::from("HELLO")
        }
    );
    assert_eq!(fs.docs[&id].body.as_str(), "HELLO world\nsecond line\nthird line\n");
}

#[test]
fn button_two_executes_the_word_under_the_pointer() {
    let (mut fs, id) = filesystem();
    fs.docs.get_mut(&id).unwrap().body = acme::TextBuf::from_text("x Snarf y");
    fs.layout.set_pane_text(id, "x Snarf y");
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 1);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let at = body_cell(&fs, id, 4, 0);
    let outcome = view.route_chord(&mut fs, &chord(Chord::Exec, at));
    assert_eq!(
        outcome,
        AcmeChordOutcome::Executed { text: TextId::Body(id), command: String::from("Snarf") }
    );
    assert_eq!(fs.snarf, b"x");
    assert!(fs.docs[&id].events.is_empty(), "no event client, no events");
}

#[test]
fn button_two_on_a_tag_word_runs_that_word() {
    let (mut fs, id) = filesystem();
    let (cw, lh) = fs.layout.metrics();
    let tag = fs.layout.text_rect(TextId::Tag(id)).unwrap();
    // " Del Snarf Put": `Put` starts at rune 11.
    let point = tag.min.add(r9_draw::Point::new(12 * cw + 2, lh / 2));
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(&mut fs, &chord(Chord::Exec, point));
    assert_eq!(
        outcome,
        AcmeChordOutcome::Executed { text: TextId::Tag(id), command: "Put".into() }
    );
}

#[test]
fn button_two_in_the_row_tag_makes_a_column() {
    let (mut fs, _) = filesystem();
    let (cw, lh) = fs.layout.metrics();
    let row = fs.layout.text_rect(TextId::RowTag).unwrap();
    let view = AcmeGpuiView::new(fs.layout.screen());
    let outcome = view.route_chord(
        &mut fs,
        &chord(Chord::Exec, row.min.add(r9_draw::Point::new(2 * cw, lh / 2))),
    );
    assert_eq!(
        outcome,
        AcmeChordOutcome::Executed { text: TextId::RowTag, command: "Newcol".into() }
    );
    assert_eq!(fs.layout.column_count(), 2);
    let exit = row.min.add(r9_draw::Point::new(26 * cw, lh / 2));
    assert_eq!(view.route_chord(&mut fs, &chord(Chord::Exec, exit)), AcmeChordOutcome::Exit);
}

#[test]
fn button_three_looks_up_the_word_under_the_pointer() {
    let (mut fs, id) = filesystem();
    let view = AcmeGpuiView::new(fs.layout.screen());
    let at = body_cell(&fs, id, 2, 1);
    let outcome = view.route_chord(&mut fs, &chord(Chord::Plumb, at));
    assert_eq!(
        outcome,
        AcmeChordOutcome::Plumbed { text: TextId::Body(id), token: String::from("second") }
    );
}

#[test]
fn buttons_two_and_three_in_the_scroll_bar_jump_and_page() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 900, 600));
    let text = (0..200).map(|line| format!("line {line}\n")).collect::<String>();
    let id = fs.alloc_window("", &text, None);
    let (_, lh) = fs.layout.metrics();
    let bar = fs.layout.pane(id).unwrap().scroll_rect;
    let view = AcmeGpuiView::new(fs.layout.screen());
    let middle = r9_draw::Point::new(bar.min.x + 3, bar.min.y + bar.dy() / 2 + 1);
    assert_eq!(
        view.route_chord(&mut fs, &chord(Chord::Exec, middle)),
        AcmeChordOutcome::Scrolled { win: id, line: 100 }
    );
    let down = r9_draw::Point::new(bar.min.x + 3, bar.min.y + 4 * lh + 1);
    assert_eq!(
        view.route_chord(&mut fs, &chord(Chord::Plumb, down)),
        AcmeChordOutcome::Scrolled { win: id, line: 104 }
    );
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
    assert_eq!(view.visible_range(&fs, id).0, fs.layout.pane(id).unwrap().frame.lines()[40].start);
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
