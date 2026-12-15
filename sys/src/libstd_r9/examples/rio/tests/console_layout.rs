//! ConsoleLayout: cell grid, wrapping, caret, hit mapping, paging, thumb and
//! scroll clamping on reflow.

use r9_draw::geom::{Point, Rectangle};
use rio::console_layout::{Caret, ConsoleLayout, TextPos};
use rio::shellfont::CellMetrics;

const DEFAULT: CellMetrics = CellMetrics { width: 12, height: 16, ascent: 14, line_spacing: 2, padding: 6 };

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn small(cols: i32, rows: i32) -> ConsoleLayout {
    // 2×3 glyphs on a 4-px pitch, no padding: easy pixel arithmetic.
    let m = CellMetrics { width: 2, height: 3, ascent: 2, line_spacing: 1, padding: 0 };
    ConsoleLayout::new(r(100, 200, 100 + 2 * cols, 200 + 4 * rows), m)
}

#[test]
fn default_metrics_give_the_classic_grid() {
    let l = ConsoleLayout::new(r(10, 20, 10 + 12 + 12 * 10 + 5, 20 + 12 + 18 * 5 + 10), DEFAULT);
    assert_eq!((l.cols, l.rows), (10, 5));
    assert_eq!(l.origin, Point::new(16, 26));
    assert_eq!((l.cell_width, l.glyph_height, l.pitch), (12, 16, 18));
    assert_eq!(l.page(), 4);
    assert_eq!(l.row_origin(2), Point::new(16, 26 + 36));
}

#[test]
fn tiny_and_inverted_bounds_keep_one_cell_and_page_one() {
    for b in [r(0, 0, 3, 3), r(50, 50, 10, 10)] {
        let l = ConsoleLayout::new(b, DEFAULT);
        assert_eq!((l.cols, l.rows, l.page()), (1, 1, 1));
    }
    assert_eq!(small(4, 2).page(), 1);
}

#[test]
fn wraps_history_and_active_line_with_caret() {
    let l = small(5, 4);
    let w = l.wrap(["hello world", ""], "term% ab", 7);
    let rows: Vec<(usize, usize, &str)> =
        w.rows.iter().map(|v| (v.line, v.start, v.text.as_str())).collect();
    assert_eq!(
        rows,
        vec![(0, 0, "hello"), (0, 5, " worl"), (0, 10, "d"), (1, 0, ""), (2, 0, "term%"), (2, 5, " ab")]
    );
    assert_eq!(w.caret, Caret { row: 5, col: 2 });
    assert_eq!(w.len(), 6);
}

#[test]
fn caret_at_a_full_row_end_stays_on_that_row() {
    let l = small(5, 4);
    let w = l.wrap(std::iter::empty::<&str>(), "abcde", 5);
    assert_eq!(w.rows.len(), 1);
    assert_eq!(w.caret, Caret { row: 0, col: 5 });
    let w = l.wrap(std::iter::empty::<&str>(), "", 0);
    assert_eq!((w.rows.len(), w.caret), (1, Caret { row: 0, col: 0 }));
    let w = l.wrap(std::iter::empty::<&str>(), "ab", 99);
    assert_eq!(w.caret, Caret { row: 0, col: 2 });
}

#[test]
fn utf8_multibyte_rows_hit_and_locate() {
    let l = small(3, 5);
    let w = l.wrap(["héllo→x"], "", 0);
    let rows: Vec<(usize, &str)> = w.rows.iter().map(|v| (v.start, v.text.as_str())).collect();
    assert_eq!(rows, vec![(0, "hél"), (4, "lo→"), (9, "x"), (0, "")]);
    // Row 1, column 2 is the arrow at byte 6.
    let pt = Point::new(100 + 2 * 2, 200 + 4);
    assert_eq!(l.hit(&w, 0, pt), TextPos { line: 0, offset: 6 });
    assert_eq!(w.locate(TextPos { line: 0, offset: 6 }), Caret { row: 1, col: 2 });
    assert_eq!(w.locate(TextPos { line: 0, offset: 9 }), Caret { row: 2, col: 0 });
    assert_eq!(w.locate(TextPos { line: 0, offset: 3 }), Caret { row: 0, col: 2 });
}

#[test]
fn hit_mapping_rounds_to_nearest_boundary_and_clamps() {
    let l = small(4, 3);
    let w = l.wrap(["abcdefg", "xy"], "", 0);
    // rows: abcd / efg / xy / "" ; 4 rows total, 3 visible, bottom aligned.
    assert_eq!(w.len(), 4);
    assert_eq!(l.visible(w.len(), 0), 1..4);
    // left half of cell 1 → offset 1, right half → offset 2 (row "efg" starts at byte 4).
    assert_eq!(l.hit(&w, 0, Point::new(102, 200)), TextPos { line: 0, offset: 5 });
    assert_eq!(l.hit(&w, 0, Point::new(103, 200)), TextPos { line: 0, offset: 6 });
    // beyond the row end → row end; above → first visible row; below → last row.
    assert_eq!(l.hit(&w, 0, Point::new(190, 204)), TextPos { line: 1, offset: 2 });
    assert_eq!(l.hit(&w, 0, Point::new(50, 10)), TextPos { line: 0, offset: 4 });
    assert_eq!(l.hit(&w, 0, Point::new(101, 999)), TextPos { line: 2, offset: 0 });
    // scrolled to the top, the first row is visible.
    assert_eq!(l.hit(&w, 1, Point::new(100, 200)), TextPos { line: 0, offset: 0 });
}

#[test]
fn caret_rect_follows_scroll_and_cell_metrics() {
    let l = ConsoleLayout::new(r(0, 0, 12 + 12 * 10, 12 + 18 * 3), DEFAULT);
    let w = l.wrap(["one", "two", "three"], "term% ", 6);
    assert_eq!(w.len(), 4);
    assert_eq!(l.caret_rect(&w, 0), Some(r(6 + 72, 6 + 36, 6 + 74, 6 + 36 + 16)));
    assert_eq!(l.caret_rect(&w, 1), None);
}

#[test]
fn scrolling_pages_and_clamps() {
    let l = small(4, 5);
    assert_eq!(l.page(), 4);
    assert_eq!(l.max_scroll(20), 15);
    assert_eq!(l.max_scroll(3), 0);
    assert_eq!(l.scroll_by(20, 0, 3), 3);
    assert_eq!(l.scroll_by(20, 10, 100), 15);
    assert_eq!(l.scroll_by(20, 10, -100), 0);
    assert_eq!(l.scroll_by(20, 10, -(l.page() as i64)), 6);
    assert_eq!(l.scroll_by(20, 0, i64::MAX), 15);
    assert_eq!(l.scroll_by(20, 15, i64::MIN), 0);
    assert_eq!(l.top_row(20, 0), 15);
    assert_eq!(l.top_row(20, 15), 0);
    assert_eq!(l.visible(3, 0), 0..3);
}

#[test]
fn reflow_clamps_scrollback_without_touching_content() {
    let history: Vec<String> = (0..6).map(|n| format!("line{n}-abcdefgh")).collect();
    let editor = String::from("term% ls");
    let narrow = small(4, 3);
    let w = narrow.wrap(history.iter().map(String::as_str), &editor, 8);
    let scrollback = narrow.max_scroll(w.len());
    assert_eq!(scrollback, w.len() - 3);

    let wide = small(40, 3);
    let w2 = wide.wrap(history.iter().map(String::as_str), &editor, 8);
    assert_eq!(w2.len(), 7);
    assert_eq!(wide.clamp_scroll(w2.len(), scrollback), 4);
    assert_eq!(wide.clamp_scroll(w2.len(), 2), 2);
    assert_eq!(history[5], "line5-abcdefgh");
    assert_eq!(editor, "term% ls");
    assert_eq!(w2.caret, Caret { row: 6, col: 8 });
}

#[test]
fn thumb_geometry() {
    let l = small(4, 5);
    let sb = r(0, 0, 12, 100);
    assert_eq!(l.thumb(sb, 20, 0), Some(r(2, 75, 10, 100)));
    assert_eq!(l.thumb(sb, 20, 15), Some(r(2, 0, 10, 25)));
    assert_eq!(l.thumb(sb, 3, 0), Some(r(2, 0, 10, 100)));
    assert_eq!(l.thumb(sb, 400, 0).map(|t| t.dy()), Some(8));
    assert_eq!(l.thumb(r(0, 0, 12, 4), 20, 0), None);
}
