//! Host tests for the multi-column layout, drag-resize, focus and frame
//! integration.

use acme::layout::{AcmeLayout, BORDER, COL_GAP, LINE_HEIGHT, MIN_COL_W, TAG_HEIGHT};
use r9_draw::geom::{Point, Rectangle};

fn layout() -> AcmeLayout {
    AcmeLayout::new(Rectangle::from_coords(0, 0, 900, 600))
}

#[test]
fn columns_split_proportionally_and_panes_stack() {
    let mut layout = layout();
    let first = layout.add_column();
    let second = layout.add_column();
    let third = layout.add_column();
    layout.add_pane(first, 1, "one", "alpha\nbeta\n");
    layout.add_pane(second, 2, "two", "gamma\n");
    layout.add_pane(third, 3, "three", "delta\n");
    assert_eq!(layout.column_count(), 3);
    assert_eq!(layout.pane_count(), 3);

    let columns = layout.columns();
    assert_eq!(columns[0].rect.min.x, 0);
    assert!(columns[0].rect.dx() >= MIN_COL_W);
    assert_eq!(columns[1].rect.min.x, columns[0].rect.max.x + COL_GAP);
    assert_eq!(columns[2].rect.max.x, 900);
    // Below the row tag and its border.
    assert_eq!(columns[0].rect.min.y, TAG_HEIGHT + BORDER);
    assert_eq!(columns[0].rect.max.y, 600);

    // Column tag, border, window tag, a one-pixel rule, body.
    let pane = layout.pane(1).unwrap();
    let col_tag = columns[0].tag_rect;
    assert_eq!(col_tag.dy(), TAG_HEIGHT);
    assert_eq!(pane.tag_rect.min.y, col_tag.max.y + BORDER);
    assert_eq!(pane.tag_rect.dy(), TAG_HEIGHT);
    assert_eq!(pane.body_rect.min.y, pane.tag_rect.max.y + 1);
    assert_eq!(pane.body_rect.max.y, 600);
    assert_eq!(pane.frame.lines()[0].text, "alpha");
}

#[test]
fn panes_in_one_column_split_vertically() {
    let mut layout = layout();
    let col = layout.add_column();
    layout.add_pane(col, 1, "one", "first\n");
    layout.add_pane(col, 2, "two", "second\n");
    assert_eq!(layout.column_count(), 1);
    assert_eq!(layout.pane_count(), 2);
    let first = layout.pane(1).unwrap();
    let second = layout.pane(2).unwrap();
    assert!(first.body_rect.max.y <= second.tag_rect.min.y);
    assert_eq!(second.tag_rect.min.y - first.body_rect.max.y, BORDER);
    assert!((first.body_rect.dy() - second.body_rect.dy()).abs() <= 1);
}

#[test]
fn dragging_a_column_boundary_resizes_both_sides() {
    let mut layout = layout();
    let first = layout.add_column();
    let second = layout.add_column();
    layout.add_pane(first, 1, "one", "");
    layout.add_pane(second, 2, "two", "");
    let old_first = layout.columns()[0].rect.dx();
    assert!(layout.drag_column_boundary(0, 500));
    let new_first = layout.columns()[0].rect.dx();
    assert!((new_first - 500).abs() <= 2, "first column {new_first}");
    assert!(new_first > old_first);
    assert_eq!(layout.columns()[1].rect.max.x, 900);
    // The last boundary cannot be dragged.
    assert!(!layout.drag_column_boundary(1, 700));
}

#[test]
fn dragging_a_pane_boundary_resizes_stacks() {
    let mut layout = layout();
    let col = layout.add_column();
    layout.add_pane(col, 1, "one", "first\n");
    layout.add_pane(col, 2, "two", "second\n");
    assert!(layout.drag_pane_boundary(0, 0, 200));
    let first = layout.pane(1).unwrap();
    let second = layout.pane(2).unwrap();
    assert!(first.body_rect.max.y <= 200);
    assert!(first.body_rect.max.y >= 180);
    assert_eq!(second.body_rect.max.y, 600);
    assert!(!layout.drag_pane_boundary(0, 1, 300));
}

#[test]
fn focus_hit_testing_and_pane_lookup() {
    let mut layout = layout();
    let first = layout.add_column();
    let second = layout.add_column();
    layout.add_pane(first, 1, "one", "alpha\n");
    layout.add_pane(second, 2, "two", "beta\n");
    assert_eq!(layout.focused(), Some(2));
    assert!(layout.focus(1));
    assert_eq!(layout.focused(), Some(1));
    let point = layout.pane(1).unwrap().body_rect.min;
    let hit = layout.pane_at(Point::new(point.x + 2, point.y + 2));
    assert_eq!(hit, Some(1));
    assert_eq!(layout.focus_at(Point::new(700, 300)), Some(2));
    assert_eq!(layout.column_at_x(0), Some(first));
    assert!(!layout.focus(99));
}

#[test]
fn frames_wrap_text_inside_narrow_bodies() {
    let mut layout = AcmeLayout::new(Rectangle::from_coords(0, 0, 100, 200));
    let col = layout.add_column();
    let text = "abcdefghij klmnopqrst uvwxyzabcd efghijklmn";
    layout.add_pane(col, 1, "wide tag text that does not matter", text);
    let pane = layout.pane(1).unwrap();
    assert!(pane.frame.lines().len() > 1);
    assert!(pane.frame.line_count() > 1);
    assert_eq!(pane.frame.lines()[0].height, LINE_HEIGHT);
    let joined: String = pane.frame.lines().iter().map(|line| line.text.clone()).collect();
    assert_eq!(joined.replace(' ', ""), text.replace(' ', ""));
}

#[test]
fn text_edits_and_screen_resizes_reach_the_frame() {
    let mut layout = layout();
    let col = layout.add_column();
    layout.add_pane(col, 1, "one", "hello");
    assert!(layout.insert_pane_text(1, 5, " world"));
    assert_eq!(layout.pane_text(1).as_deref(), Some("hello world"));
    assert!(layout.delete_pane_text(1, 5, 11));
    assert_eq!(layout.pane_text(1).as_deref(), Some("hello"));
    layout.set_pane_text(1, "replaced\n");
    assert_eq!(layout.pane_text(1).as_deref(), Some("replaced\n"));
    layout.set_screen(Rectangle::from_coords(0, 0, 400, 300));
    assert_eq!(layout.screen().max.x, 400);
    assert!(layout.columns()[0].rect.max.x <= 400);
    assert!(layout.scroll_to(1, 0));
}

#[test]
fn removing_the_last_pane_removes_its_column() {
    let mut layout = layout();
    let first = layout.add_column();
    let second = layout.add_column();
    layout.add_pane(first, 1, "one", "");
    layout.add_pane(second, 2, "two", "");
    assert!(layout.remove_pane(2));
    assert_eq!(layout.column_count(), 1);
    assert_eq!(layout.focused(), Some(1));
    assert!(layout.remove_pane(1));
    assert_eq!(layout.column_count(), 0);
    assert_eq!(layout.pane_count(), 0);
}
