//! rc shell selection, chord cut/paste and the B2 editing menu (design §5 "Delivery").

use r9_draw::geom::{Point, Rectangle};
use rio::console_layout::{ConsoleLayout, TextPos, VisualRow};
use rio::pointer::{LogicalSample, Wheel};
use rio::shell_edit::{EDIT_MENU, EditItem, Selection, ShellAction, ShellEditor, ShellText};
use rio::shellfont::CellMetrics;

struct Term {
    history: Vec<String>,
    prompt: String,
    input: String,
    cursor: usize,
}

impl ShellText for Term {
    fn history_len(&self) -> usize {
        self.history.len()
    }
    fn history_line(&self, n: usize) -> &str {
        &self.history[n]
    }
    fn prompt(&self) -> &str {
        &self.prompt
    }
    fn input(&self) -> &str {
        &self.input
    }
    fn cursor(&self) -> usize {
        self.cursor
    }
}

impl Term {
    fn new(history: &[&str], prompt: &str, input: &str) -> Self {
        Term {
            history: history.iter().map(|s| s.to_string()).collect(),
            prompt: prompt.into(),
            input: input.into(),
            cursor: input.chars().count(),
        }
    }

    fn apply(&mut self, actions: &[ShellAction]) {
        for a in actions {
            if let ShellAction::EditLine { text, cursor } = a {
                self.input = text.clone();
                self.cursor = *cursor;
            }
        }
    }
}

fn p(line: usize, offset: usize) -> TextPos {
    TextPos { line, offset }
}

fn ls(buttons: u8) -> LogicalSample {
    LogicalSample { x: 7, y: 9, buttons, wheel: None }
}

/// Feed `(mask, pos)` samples, collecting all actions.
fn run(ed: &mut ShellEditor, t: &Term, samples: &[(u8, TextPos)], snarf: &str) -> Vec<ShellAction> {
    samples.iter().flat_map(|&(b, pos)| ed.pointer(t, &ls(b), pos, snarf)).collect()
}

fn snarfed(actions: &[ShellAction]) -> Option<&str> {
    actions.iter().find_map(|a| match a {
        ShellAction::SetSnarf(s) => Some(s.as_str()),
        _ => None,
    })
}

fn has_menu(actions: &[ShellAction]) -> bool {
    actions
        .iter()
        .any(|a| matches!(a, ShellAction::OpenEditMenu(_) | ShellAction::OpenWindowMenu(_)))
}

fn select(ed: &mut ShellEditor, t: &Term, from: TextPos, to: TextPos) {
    assert!(run(ed, t, &[(1, from), (1, to), (0, to)], "").is_empty());
}

#[test]
fn b1_drag_selects_within_history_and_keeps_it_after_release() {
    let t = Term::new(&["hello world", "second"], "% ", "ls");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 6), p(0, 11));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("world"));
    let sel = ed.selection(&t).unwrap();
    assert_eq!(sel.ordered(), (p(0, 6), p(0, 11)));
}

#[test]
fn backwards_drag_orders_the_range() {
    let t = Term::new(&["hello world"], "% ", "");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 5), p(0, 0));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("hello"));
}

#[test]
fn selection_across_wrapped_rows_uses_layout_hits() {
    let m = CellMetrics { width: 2, height: 3, ascent: 2, line_spacing: 1, padding: 0 };
    let layout = ConsoleLayout::new(Rectangle::from_coords(0, 0, 8, 40), m);
    let t = Term::new(&["abcdefghij"], "% ", "");
    let wrapped = layout.wrap(t.history.iter().map(String::as_str), "% ", 2);
    assert_eq!(wrapped.rows[0].text, "abcd");
    let from = layout.hit(&wrapped, 0, Point::new(2, 1));
    let to = layout.hit(&wrapped, 0, Point::new(4, 5));
    assert_eq!((from, to), (p(0, 1), p(0, 6)));
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, from, to);
    assert_eq!(ed.selected_text(&t).as_deref(), Some("bcdef"));
    let sel = ed.selection(&t).unwrap();
    assert_eq!(sel.row_span(&wrapped.rows[0]), Some(1..4));
    assert_eq!(sel.row_span(&wrapped.rows[1]), Some(0..2));
    assert_eq!(sel.row_span(&wrapped.rows[2]), None);
}

#[test]
fn selection_spans_history_prompt_and_editor() {
    let t = Term::new(&["one", "two"], "% ", "echo hi");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(1, 1), p(2, 6));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("wo\n% echo"));
}

#[test]
fn cut_on_history_only_copies_without_editing() {
    let t = Term::new(&["hello world"], "% ", "ls");
    let mut ed = ShellEditor::default();
    let out = run(
        &mut ed,
        &t,
        &[(1, p(0, 0)), (1, p(0, 5)), (3, p(0, 5)), (1, p(0, 5)), (0, p(0, 5))],
        "",
    );
    assert_eq!(out, vec![ShellAction::SetSnarf("hello".into())]);
    assert_eq!(ed.selected_text(&t).as_deref(), Some("hello"));
}

#[test]
fn cut_in_prompt_is_copy_only() {
    let t = Term::new(&[], "term% ", "ls");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(1, p(0, 0)), (1, p(0, 4)), (3, p(0, 4))], "");
    assert_eq!(out, vec![ShellAction::SetSnarf("term".into())]);
}

#[test]
fn cut_spanning_removes_only_the_editor_part() {
    let mut t = Term::new(&["one"], "% ", "echo hi");
    let mut ed = ShellEditor::default();
    let out = run(
        &mut ed,
        &t,
        &[(1, p(0, 1)), (1, p(1, 6)), (3, p(1, 6)), (1, p(1, 6)), (0, p(1, 6))],
        "",
    );
    assert_eq!(
        out,
        vec![
            ShellAction::SetSnarf("ne\n% echo".into()),
            ShellAction::EditLine { text: " hi".into(), cursor: 0 },
        ]
    );
    t.apply(&out);
    assert_eq!(ed.selection(&t).unwrap().ordered(), (p(1, 2), p(1, 2)));
}

#[test]
fn cut_inside_editor_removes_selection() {
    let t = Term::new(&[], "% ", "echo hello there");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(1, p(0, 7)), (1, p(0, 13)), (3, p(0, 13))], "");
    assert_eq!(
        out,
        vec![
            ShellAction::SetSnarf("hello ".into()),
            ShellAction::EditLine { text: "echo there".into(), cursor: 5 },
        ]
    );
}

#[test]
fn cut_with_empty_selection_does_nothing() {
    let t = Term::new(&["x"], "% ", "ls");
    let mut ed = ShellEditor::default();
    assert!(
        run(&mut ed, &t, &[(1, p(1, 3)), (3, p(1, 3)), (1, p(1, 3)), (0, p(1, 3))], "").is_empty()
    );
}

#[test]
fn paste_replaces_editor_selection() {
    let mut t = Term::new(&[], "% ", "echo old tail");
    let mut ed = ShellEditor::default();
    let out = run(
        &mut ed,
        &t,
        &[(1, p(0, 7)), (1, p(0, 10)), (5, p(0, 10)), (1, p(0, 10)), (0, p(0, 10))],
        "new",
    );
    assert_eq!(out, vec![ShellAction::EditLine { text: "echo new tail".into(), cursor: 8 }]);
    t.apply(&out);
    assert_eq!(ed.selected_text(&t).as_deref(), Some("new"));
}

#[test]
fn paste_at_click_point_in_editor() {
    let t = Term::new(&[], "% ", "ab");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(1, p(0, 3)), (5, p(0, 3))], "XY");
    assert_eq!(out, vec![ShellAction::EditLine { text: "aXYb".into(), cursor: 3 }]);
}

#[test]
fn paste_with_history_selection_inserts_at_cursor() {
    let mut t = Term::new(&["hist"], "% ", "abc");
    t.cursor = 1;
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(1, p(0, 0)), (1, p(0, 4)), (5, p(0, 4))], "Z");
    assert_eq!(out, vec![ShellAction::EditLine { text: "aZbc".into(), cursor: 2 }]);
}

#[test]
fn paste_spanning_replaces_editor_part_only() {
    let t = Term::new(&["hist"], "% ", "abc def");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(1, p(0, 2)), (1, p(1, 5)), (5, p(1, 5))], "Q");
    assert_eq!(out, vec![ShellAction::EditLine { text: "Q def".into(), cursor: 1 }]);
}

#[test]
fn paste_with_empty_snarf_is_a_no_op() {
    let t = Term::new(&[], "% ", "abc");
    let mut ed = ShellEditor::default();
    assert!(
        run(
            &mut ed,
            &t,
            &[(1, p(0, 2)), (1, p(0, 4)), (5, p(0, 4)), (1, p(0, 4)), (0, p(0, 4))],
            ""
        )
        .is_empty()
    );
}

#[test]
fn b2_alone_requests_the_edit_menu() {
    let t = Term::new(&[], "% ", "");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(2, p(0, 0)), (2, p(0, 1)), (0, p(0, 1))], "");
    assert_eq!(out, vec![ShellAction::OpenEditMenu(Point::new(7, 9))]);
    assert_eq!(EDIT_MENU, [EditItem::Cut, EditItem::Paste, EditItem::Snarf, EditItem::Plumb, EditItem::Send]);
    let labels: Vec<_> = EDIT_MENU.iter().map(|i| i.label()).collect();
    assert_eq!(labels, ["cut", "paste", "snarf", "plumb", "send"]);
}

#[test]
fn b3_alone_requests_the_window_menu() {
    let t = Term::new(&[], "% ", "");
    let mut ed = ShellEditor::default();
    let out = run(&mut ed, &t, &[(4, p(0, 0)), (6, p(0, 0)), (4, p(0, 0)), (0, p(0, 0))], "");
    assert_eq!(out, vec![ShellAction::OpenWindowMenu(Point::new(7, 9))]);
}

#[test]
fn chord_edges_fire_once_and_suppress_menus() {
    let t = Term::new(&["hello"], "% ", "");
    let mut ed = ShellEditor::default();
    let out = run(
        &mut ed,
        &t,
        &[
            (1, p(0, 0)),
            (1, p(0, 5)),
            (3, p(0, 5)),
            (3, p(0, 2)),
            (3, p(0, 1)),
            (1, p(0, 0)),
            (0, p(0, 0)),
        ],
        "",
    );
    assert_eq!(out, vec![ShellAction::SetSnarf("hello".into())]);
    assert_eq!(ed.selected_text(&t).as_deref(), Some("hello"));
    let out = run(
        &mut ed,
        &t,
        &[(1, p(0, 0)), (1, p(0, 5)), (3, p(0, 5)), (2, p(0, 5)), (0, p(0, 5))],
        "",
    );
    assert_eq!(out, vec![ShellAction::SetSnarf("hello".into())]);
    let out = run(
        &mut ed,
        &t,
        &[(1, p(0, 0)), (1, p(0, 5)), (5, p(0, 5)), (4, p(0, 5)), (0, p(0, 5))],
        "",
    );
    assert!(!has_menu(&out));
}

#[test]
fn rechord_after_release_fires_again() {
    let t = Term::new(&["hello"], "% ", "");
    let mut ed = ShellEditor::default();
    let out = run(
        &mut ed,
        &t,
        &[
            (1, p(0, 0)),
            (1, p(0, 5)),
            (3, p(0, 5)),
            (1, p(0, 5)),
            (3, p(0, 5)),
            (1, p(0, 5)),
            (0, p(0, 5)),
        ],
        "",
    );
    assert_eq!(snarfed(&out), Some("hello"));
    assert_eq!(out.len(), 2);
}

#[test]
fn cut_then_paste_traces() {
    let mut t = Term::new(&[], "% ", "abc");
    let mut ed = ShellEditor::default();
    let cut = run(
        &mut ed,
        &t,
        &[(1, p(0, 2)), (1, p(0, 3)), (3, p(0, 3)), (1, p(0, 3)), (0, p(0, 3))],
        "",
    );
    let snarf = snarfed(&cut).unwrap().to_string();
    assert_eq!(snarf, "a");
    t.apply(&cut);
    assert_eq!((t.input.as_str(), t.cursor), ("bc", 0));
    let paste = run(&mut ed, &t, &[(1, p(0, 4)), (5, p(0, 4)), (1, p(0, 4)), (0, p(0, 4))], &snarf);
    assert_eq!(paste, vec![ShellAction::EditLine { text: "bca".into(), cursor: 3 }]);
    assert_eq!(
        run(&mut ed, &t, &[(2, p(0, 0))], ""),
        vec![ShellAction::OpenEditMenu(Point::new(7, 9))]
    );
}

#[test]
fn wheel_pulses_are_ignored() {
    let t = Term::new(&["hello"], "% ", "");
    let mut ed = ShellEditor::default();
    let w = LogicalSample { x: 0, y: 0, buttons: 2, wheel: Some(Wheel::Up) };
    assert!(ed.pointer(&t, &w, p(0, 0), "").is_empty());
}

#[test]
fn menu_items_act_on_selection_and_snarf() {
    let t = Term::new(&["hello"], "% ", "echo ");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 0), p(0, 5));
    assert_eq!(ed.menu(&t, EditItem::Snarf, ""), vec![ShellAction::SetSnarf("hello".into())]);
    assert_eq!(ed.menu(&t, EditItem::Cut, ""), vec![ShellAction::SetSnarf("hello".into())]);
    assert_eq!(
        ed.menu(&t, EditItem::Paste, "xy"),
        vec![ShellAction::EditLine { text: "echo xy".into(), cursor: 7 }]
    );
    select(&mut ed, &t, p(0, 0), p(0, 5));
    assert_eq!(
        ed.menu(&t, EditItem::Send, "zz"),
        vec![ShellAction::SetSnarf("hello".into()), ShellAction::Submit("echo hello".into())]
    );
    assert!(ed.selection(&t).is_none());
    assert_eq!(
        ed.menu(&t, EditItem::Send, "date\n"),
        vec![ShellAction::Submit("echo date".into())]
    );
    assert!(ed.menu(&t, EditItem::Snarf, "").is_empty());
}

fn plumbed(data: &str, click: Option<usize>) -> Vec<ShellAction> {
    vec![ShellAction::Plumb { data: data.into(), click }]
}

#[test]
fn plumb_sends_a_selection_without_click() {
    let t = Term::new(&["see /sys/src/cmd/rio/wind.c:795 now", "next"], "% ", "");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 4), p(0, 31));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("/sys/src/cmd/rio/wind.c:795", None));
    select(&mut ed, &t, p(1, 2), p(0, 32));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("now\nne", None));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("now\nne"));
}

#[test]
fn plumb_widens_an_empty_selection_to_the_blank_delimited_word() {
    let t = Term::new(&["open\tfoo.c:12 bar", "x"], "% ", "lc /tmp");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 8), p(0, 8));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("foo.c:12", Some(3)));
    select(&mut ed, &t, p(0, 5), p(0, 5));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("foo.c:12", Some(0)));
    select(&mut ed, &t, p(0, 13), p(0, 13));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("foo.c:12", Some(8)));
    select(&mut ed, &t, p(0, 17), p(0, 17));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("bar", Some(3)));
    select(&mut ed, &t, p(0, 4), p(0, 4));
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("open", Some(4)));
    assert_eq!(ed.selection(&t), Some(Selection { anchor: p(0, 4), head: p(0, 4) }));
}

#[test]
fn plumb_without_a_selection_uses_the_input_cursor() {
    let mut t = Term::new(&["hi"], "% ", "lc /tmp/ü.c");
    let mut ed = ShellEditor::default();
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("/tmp/ü.c", Some(8)));
    t.cursor = 2;
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("lc", Some(2)));
    t.cursor = 3;
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("/tmp/ü.c", Some(0)));
    let t = Term::new(&[], "% ", "");
    assert_eq!(ed.menu(&t, EditItem::Plumb, ""), plumbed("", Some(0)));
}

#[test]
fn multibyte_text_stays_on_char_boundaries() {
    let mut t = Term::new(&["héllo wörld"], "» ", "日本語テキスト");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(0, 7), p(0, 13));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("wörld"));
    let prompt = "» ".len();
    let out = run(
        &mut ed,
        &t,
        &[(1, p(1, prompt + 3)), (1, p(1, prompt + 10)), (3, p(1, prompt + 10)), (0, p(1, 0))],
        "",
    );
    assert_eq!(
        out,
        vec![
            ShellAction::SetSnarf("本語".into()),
            ShellAction::EditLine { text: "日テキスト".into(), cursor: 1 }
        ]
    );
    t.apply(&out);
    let out = run(
        &mut ed,
        &t,
        &[(1, p(1, prompt + 3)), (1, p(1, prompt + 4)), (0, p(1, prompt + 4))],
        "",
    );
    assert!(out.is_empty());
    assert_eq!(ed.selected_text(&t).as_deref(), Some(""));
    let out = ed.menu(&t, EditItem::Paste, "ü");
    assert_eq!(out, vec![ShellAction::EditLine { text: "日üテキスト".into(), cursor: 2 }]);
}

#[test]
fn positions_clamp_after_trim_and_shrink() {
    let mut t = Term::new(&["aaaa", "bbbb", "cccc"], "% ", "input");
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(1, 1), p(3, 7));
    t.history.remove(0);
    ed.lines_dropped(1);
    t.input = "in".into();
    t.cursor = 2;
    assert_eq!(ed.selection(&t).unwrap().ordered(), (p(0, 1), p(2, 4)));
    assert_eq!(ed.selected_text(&t).as_deref(), Some("bbb\ncccc\n% in"));
    ed.lines_dropped(5);
    assert_eq!(ed.selection(&t).unwrap().ordered(), (p(0, 0), p(0, 0)));
    let mut ed = ShellEditor::default();
    select(&mut ed, &t, p(9, 99), p(9, 99));
    assert_eq!(ed.selection(&t).unwrap().ordered(), (p(2, 4), p(2, 4)));
    let t2 = Term::new(&["é"], "% ", "");
    ed.set_selection(Some(Selection { anchor: p(0, 1), head: p(0, 2) }));
    assert_eq!(ed.selection(&t2).unwrap().ordered(), (p(0, 0), p(0, 2)));
}

#[test]
fn row_span_handles_multi_line_and_empty_rows() {
    let sel = Selection { anchor: p(2, 3), head: p(0, 2) };
    let row = |line, start, text: &str| VisualRow { line, start, text: text.into() };
    assert_eq!(sel.row_span(&row(0, 0, "abcd")), Some(2..4));
    assert_eq!(sel.row_span(&row(1, 4, "xyz")), Some(0..3));
    assert_eq!(sel.row_span(&row(1, 0, "")), None);
    assert_eq!(sel.row_span(&row(2, 0, "ab")), Some(0..2));
    assert_eq!(sel.row_span(&row(2, 2, "cdef")), Some(0..1));
    assert_eq!(sel.row_span(&row(3, 0, "zz")), None);
}
