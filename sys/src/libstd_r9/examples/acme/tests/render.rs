//! Pixel and layout tests for acme's text rendering: glyph cells, wrap,
//! scroll thumbs, selections, ticks, buttons and hit-testing.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use acme::font::AcmeFont;
use acme::gpui_view::{AcmeGpuiView, AcmeInputOutcome, scrpos};
use acme::{AcmeFs, RuneRange, TextId};
use r9_desktop_config::ColorRole;
use r9_draw::fontfile::StdFontSource;
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::SoftwareScenePresenter;
use r9_gpui::theme::Theme;
use r9_gpui::{SoftwareSurface, px};

fn classic(role: ColorRole) -> Color {
    Theme::classic().color(role)
}

fn body_back() -> Color {
    classic(ColorRole::WindowBg)
}
fn body_bord() -> Color {
    classic(ColorRole::FocusBorder)
}
fn body_high() -> Color {
    classic(ColorRole::SelectionBg)
}
fn col_button() -> Color {
    classic(ColorRole::TitleBg)
}
fn mod_button() -> Color {
    classic(ColorRole::TitleFocused)
}
fn tag_back() -> Color {
    classic(ColorRole::MenuBg)
}
fn tag_bord() -> Color {
    classic(ColorRole::IdleBorder)
}
fn text() -> Color {
    classic(ColorRole::WindowFg)
}

const W: i32 = 900;
const H: i32 = 600;

struct Raster {
    w: i32,
    h: i32,
    px: RefCell<Vec<u32>>,
}

impl SoftwareSurface for Raster {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        let mut px = self.px.borrow_mut();
        for y in rect.min.y.max(0)..rect.max.y.min(self.h) {
            for x in rect.min.x.max(0)..rect.max.x.min(self.w) {
                px[(y * self.w + x) as usize] = color.0;
            }
        }
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Raster {
    fn at(&self, p: Point) -> Color {
        Color(self.px.borrow()[(p.y * self.w + p.x) as usize])
    }
}

fn render(fs: &AcmeFs, view: &AcmeGpuiView) -> Rc<Raster> {
    let screen = fs.layout.screen();
    let raster = Rc::new(Raster {
        w: screen.dx(),
        h: screen.dy(),
        px: RefCell::new(vec![0; (screen.dx() * screen.dy()) as usize]),
    });
    let mut presenter =
        SoftwareScenePresenter::new(raster.clone() as Rc<dyn SoftwareSurface>, W as u32, H as u32);
    view.present(fs, &mut presenter).unwrap();
    raster
}

fn model(body: &str) -> (AcmeFs, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, W, H));
    let id = fs.alloc_window("", body, None);
    let end = fs.docs[&id].body.len_chars();
    fs.set_sel(TextId::Body(id), RuneRange::caret(end));
    (fs, id)
}

// Every pixel of the cell at `origin` is ink exactly where the face says.
fn assert_cell(raster: &Raster, font: &AcmeFont, origin: Point, ch: char, back: Color) {
    let runs = font.runs(ch);
    for y in 0..font.height() {
        for x in 0..font.width() {
            let inked = runs.iter().any(|r| r.y == y && r.x0 <= x && x < r.x1);
            let got = raster.at(origin.add(Point::new(x, y)));
            let want = if inked { text() } else { back };
            assert_eq!(got, want, "{ch:?} at {origin:?} + ({x}, {y})");
        }
    }
}

fn cell(fs: &AcmeFs, t: TextId, col: i32, row: i32) -> Point {
    let (cw, lh) = fs.layout.metrics();
    fs.layout.text_rect(t).unwrap().min.add(Point::new(col * cw, row * lh))
}

#[test]
fn body_text_appears_in_its_cells() {
    let (fs, id) = model("hello world\nab\tc\n");
    let view = AcmeGpuiView::new(fs.layout.screen());
    let raster = render(&fs, &view);
    let body = TextId::Body(id);
    for (col, ch) in "hello world".chars().enumerate() {
        assert_cell(&raster, view.font(), cell(&fs, body, col as i32, 0), ch, body_back());
    }
    assert_cell(&raster, view.font(), cell(&fs, body, 0, 1), 'a', body_back());
    assert_cell(&raster, view.font(), cell(&fs, body, 1, 1), 'b', body_back());
    // A tab advances to the next 8-cell stop.
    assert_cell(&raster, view.font(), cell(&fs, body, 8, 1), 'c', body_back());
    for col in 2..8 {
        assert_cell(&raster, view.font(), cell(&fs, body, col, 1), ' ', body_back());
    }
}

#[test]
fn row_column_and_window_tags_show_their_text() {
    let (fs, id) = model("");
    let view = AcmeGpuiView::new(fs.layout.screen());
    let raster = render(&fs, &view);
    let font = view.font();
    for (col, ch) in "Newcol Kill".chars().enumerate() {
        assert_cell(&raster, font, cell(&fs, TextId::RowTag, col as i32, 0), ch, tag_back());
    }
    let column = fs.layout.columns()[0].id;
    for (col, ch) in "New Cut".chars().enumerate() {
        assert_cell(
            &raster,
            font,
            cell(&fs, TextId::ColTag(column), col as i32, 0),
            ch,
            tag_back(),
        );
    }
    for (col, ch) in " Del Snarf".chars().enumerate() {
        assert_cell(&raster, font, cell(&fs, TextId::Tag(id), col as i32, 0), ch, tag_back());
    }
    let tag = fs.layout.pane(id).unwrap().tag_rect;
    let col_tag = fs.layout.columns()[0].tag_rect;
    assert_eq!(raster.at(col_tag.min.add(Point::new(5, 5))), col_button());
    // The window button: a BORD frame two pixels wide.
    assert_eq!(raster.at(tag.min), tag_bord());
    assert_eq!(raster.at(tag.min.add(Point::new(5, 5))), tag_back());
    // The rule between tag and body.
    assert_eq!(raster.at(Point::new(tag.max.x - 3, tag.max.y)), tag_bord());
}

#[test]
fn layout_follows_harvey_geometry() {
    let (fs, id) = model("x\n");
    let (_, lh) = fs.layout.metrics();
    let pane = fs.layout.pane(id).unwrap();
    let column = &fs.layout.columns()[0];
    assert_eq!(fs.layout.row_tag_rect(), Rectangle::from_coords(0, 0, W, lh));
    assert_eq!(column.tag_rect, Rectangle::from_coords(0, lh + 2, W, 2 * lh + 2));
    assert_eq!(pane.tag_rect, Rectangle::from_coords(0, 2 * lh + 4, W, 3 * lh + 4));
    assert_eq!(pane.body_all.min.y, pane.tag_rect.max.y + 1);
    assert_eq!(pane.scroll_rect.dx(), 12);
    assert_eq!(pane.body_rect.min.x, 16);
    assert_eq!(fs.layout.text_rect(TextId::Tag(id)).unwrap().min.x, 16);
}

#[test]
fn a_dirty_window_shows_the_modified_button() {
    let (mut fs, id) = model("x");
    let view = AcmeGpuiView::new(fs.layout.screen());
    let tag = fs.layout.pane(id).unwrap().tag_rect;
    let inside = tag.min.add(Point::new(5, 5));
    assert_eq!(render(&fs, &view).at(inside), tag_back());
    fs.type_rune(TextId::Body(id), 'y');
    assert_eq!(render(&fs, &view).at(inside), mod_button());
}

#[test]
fn long_lines_wrap_at_the_body_edge() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 16 + 12 * 10, 300));
    let id = fs.alloc_window("", "abcdefghijklmnopqrstuvwxyz", None);
    fs.set_sel(TextId::Body(id), RuneRange::caret(0));
    let body = TextId::Body(id);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let raster = {
        let screen = fs.layout.screen();
        let raster = Rc::new(Raster {
            w: screen.dx(),
            h: screen.dy(),
            px: RefCell::new(vec![0; (screen.dx() * screen.dy()) as usize]),
        });
        let mut p = SoftwareScenePresenter::new(raster.clone() as Rc<dyn SoftwareSurface>, 1, 1);
        view.present(&fs, &mut p).unwrap();
        raster
    };
    assert_eq!(fs.layout.pt_of_char(body, 10), Some(cell(&fs, body, 0, 1)));
    assert_eq!(fs.layout.pt_of_char(body, 25), Some(cell(&fs, body, 5, 2)));
    assert_cell(&raster, view.font(), cell(&fs, body, 0, 1), 'k', body_back());
    assert_cell(&raster, view.font(), cell(&fs, body, 5, 2), 'z', body_back());
}

#[test]
fn scrpos_matches_harvey() {
    let r = Rectangle::from_coords(0, 100, 12, 300);
    assert_eq!(scrpos(r, 0, 10, 0), r);
    assert_eq!(scrpos(r, 0, 100, 100), r);
    assert_eq!(scrpos(r, 25, 75, 100), Rectangle::from_coords(0, 150, 12, 250));
    assert_eq!(scrpos(r, 100, 100, 100), Rectangle::from_coords(0, 298, 12, 300));
}

#[test]
fn the_scroll_thumb_covers_the_visible_runes() {
    let text = (0..200).map(|n| format!("line {n:03}\n")).collect::<String>();
    let (mut fs, id) = model(&text);
    fs.layout.scroll_to(id, 50);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let rows = fs.layout.visible_lines(id);
    assert_eq!(view.visible_range(&fs, id), (50 * 9, (50 + rows) * 9));
    let bar = fs.layout.pane(id).unwrap().scroll_rect;
    let thumb = scrpos(bar, 50 * 9, (50 + rows) * 9, 200 * 9);
    assert!(thumb.min.y > bar.min.y && thumb.max.y < bar.max.y);
    let raster = render(&fs, &view);
    assert_eq!(raster.at(Point::new(bar.min.x + 3, thumb.min.y)), body_back());
    assert_eq!(raster.at(Point::new(bar.min.x + 3, thumb.max.y - 1)), body_back());
    assert_eq!(raster.at(Point::new(thumb.max.x - 1, thumb.min.y + 1)), body_bord());
    assert_eq!(raster.at(Point::new(bar.min.x + 3, thumb.min.y - 1)), body_bord());
    assert_eq!(raster.at(Point::new(bar.min.x + 3, thumb.max.y)), body_bord());
    // The first visible line is line 50.
    let body = TextId::Body(id);
    for (col, ch) in "line 050".chars().enumerate() {
        assert_cell(&raster, view.font(), cell(&fs, body, col as i32, 0), ch, body_back());
    }
}

#[test]
fn the_selection_is_highlighted_per_rune_and_to_the_edge_after_a_newline() {
    let (mut fs, id) = model("hello world\nsecond line\n");
    let body = TextId::Body(id);
    fs.set_sel(body, RuneRange::new(6, 14));
    let view = AcmeGpuiView::new(fs.layout.screen());
    let raster = render(&fs, &view);
    let font = view.font();
    for (col, ch) in "world".chars().enumerate() {
        assert_cell(&raster, font, cell(&fs, body, 6 + col as i32, 0), ch, body_high());
    }
    assert_cell(&raster, font, cell(&fs, body, 5, 0), ' ', body_back());
    let rect = fs.layout.text_rect(body).unwrap();
    assert_eq!(raster.at(Point::new(rect.max.x - 1, rect.min.y + 1)), body_high());
    assert_cell(&raster, font, cell(&fs, body, 0, 1), 's', body_high());
    assert_cell(&raster, font, cell(&fs, body, 1, 1), 'e', body_high());
    assert_cell(&raster, font, cell(&fs, body, 2, 1), 'c', body_back());
}

#[test]
fn an_empty_selection_draws_libframes_tick() {
    let (mut fs, id) = model("hello\n");
    let body = TextId::Body(id);
    fs.set_sel(body, RuneRange::caret(3));
    let view = AcmeGpuiView::new(fs.layout.screen());
    let raster = render(&fs, &view);
    let (_, lh) = fs.layout.metrics();
    let at = cell(&fs, body, 3, 0);
    for y in 0..lh {
        assert_eq!(raster.at(at.add(Point::new(0, y))), text(), "stem row {y}");
    }
    for dx in -1..2 {
        assert_eq!(raster.at(at.add(Point::new(dx, 0))), text());
        assert_eq!(raster.at(at.add(Point::new(dx, lh - 1))), text());
    }
    assert_eq!(raster.at(at.add(Point::new(-1, lh / 2))), body_back());
}

#[test]
fn hit_testing_maps_points_to_runes_with_scrolling() {
    let text = (0..100).map(|n| format!("row{n:02}\n")).collect::<String>();
    let (mut fs, id) = model(&text);
    let body = TextId::Body(id);
    let p = cell(&fs, body, 2, 1).add(Point::new(3, 3));
    assert_eq!(fs.layout.char_of_pt(body, p), Some(6 + 2));
    fs.layout.scroll_to(id, 10);
    assert_eq!(fs.layout.char_of_pt(body, p), Some(11 * 6 + 2));
    assert_eq!(fs.layout.pt_of_char(body, 11 * 6 + 2), Some(cell(&fs, body, 2, 1)));
    assert_eq!(fs.layout.pt_of_char(body, 0), None);
    let tag = TextId::Tag(id);
    let q = fs.layout.char_of_pt(tag, cell(&fs, tag, 2, 0).add(Point::new(1, 1)));
    assert_eq!(q, Some(2));
}

#[test]
fn button_one_selects_sweeps_and_double_clicks_real_text() {
    let (mut fs, id) = model("alpha beta gamma\n");
    let body = TextId::Body(id);
    let view = AcmeGpuiView::new(fs.layout.screen());
    let at = |fs: &AcmeFs, col: i32| {
        let p = cell(fs, body, col, 0).add(Point::new(2, 4));
        r9_gpui::Point::new(px(p.x as f32), px(p.y as f32))
    };
    let (p6, p10, p12) = (at(&fs, 6), at(&fs, 10), at(&fs, 12));
    let down = view.press(&mut fs, p6, 1);
    assert_eq!(down, Some(AcmeInputOutcome::Selected { text: body, range: RuneRange::caret(6) }));
    let swept = view.sweep(&mut fs, p10);
    assert_eq!(
        swept,
        Some(AcmeInputOutcome::Selected { text: body, range: RuneRange::new(6, 10) })
    );
    assert_eq!(fs.docs[&id].sel, RuneRange::new(6, 10));
    view.press(&mut fs, p12, 2);
    assert_eq!(fs.docs[&id].sel, RuneRange::new(11, 16));
    // Typing goes to the text last clicked: here the tag.
    let tag = TextId::Tag(id);
    let p = cell(&fs, tag, 0, 0).add(Point::new(1, 4));
    view.press(&mut fs, r9_gpui::Point::new(px(p.x as f32), px(p.y as f32)), 1);
    view.type_rune(&mut fs, 'Z');
    assert!(fs.docs[&id].tag.starts_with("Z Del"));
}

#[test]
fn button_one_in_the_scroll_bar_scrolls_back() {
    let text = (0..300).map(|n| format!("{n}\n")).collect::<String>();
    let (mut fs, id) = model(&text);
    fs.layout.scroll_to(id, 100);
    let (_, lh) = fs.layout.metrics();
    let bar = fs.layout.pane(id).unwrap().scroll_rect;
    let view = AcmeGpuiView::new(fs.layout.screen());
    let p = bar.min.add(Point::new(4, 5 * lh + 2));
    let outcome = view.press(&mut fs, r9_gpui::Point::new(px(p.x as f32), px(p.y as f32)), 1);
    assert_eq!(outcome, Some(AcmeInputOutcome::Scrolled { win: id, line: 95 }));
}

fn fixture_font() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../xtask/fixtures/root/lib/font/bit/fixed/unicode.6x13.font")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn a_plan9_font_sets_the_cell_and_draws_its_glyphs() {
    let font = Rc::new(AcmeFont::load(&fixture_font(), &StdFontSource).expect("fixture font"));
    assert_eq!((font.width(), font.height()), (6, 13));
    assert!(!font.runs('A').is_empty());
    assert!(font.runs(' ').is_empty());
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, W, H));
    fs.layout.set_metrics(font.width(), font.height());
    let id = fs.alloc_window("", "Acme\n", None);
    fs.set_sel(TextId::Body(id), RuneRange::caret(5));
    assert_eq!(fs.layout.row_tag_rect().dy(), 13);
    let view = AcmeGpuiView::with_font(fs.layout.screen(), font.clone());
    let raster = render(&fs, &view);
    for (col, ch) in "Acme".chars().enumerate() {
        assert_cell(&raster, &font, cell(&fs, TextId::Body(id), col as i32, 0), ch, body_back());
    }
}

#[test]
fn later_font_ranges_lose_runes_earlier_ranges_hold() {
    let text = "13 10\n0x0000 0x001F a\n0x0000 0x00FF b\n0x0040 0x0050 5 c\n";
    let out = acme::font::first_match_ranges(text).unwrap();
    assert_eq!(out, "13 10\n0x0 0x1F 0 a\n0x20 0xFF 32 b\n");
}
