use sam::{Buffer, BufferError, Span};

#[test]
fn inserts_and_deletes_move_text_around_the_gap() {
    let mut buffer = Buffer::new("hello world");
    buffer.set_cursor(5).unwrap();
    let inserted = buffer.insert(" there").unwrap();
    assert_eq!(inserted, Span { start: 5, end: 11 });
    assert_eq!(buffer.text(), "hello there world");
    assert_eq!(buffer.cursor(), 11);

    buffer.set_cursor(0).unwrap();
    buffer.insert(">> ").unwrap();
    assert_eq!(buffer.text(), ">> hello there world");
    buffer.delete(Span { start: 0, end: 3 }).unwrap();
    assert_eq!(buffer.text(), "hello there world");
    assert_eq!(buffer.cursor(), 0);
}

#[test]
fn multibyte_text_edits_stay_on_character_boundaries() {
    let mut buffer = Buffer::new("αβγ");
    assert_eq!(buffer.char_at(0), Some('α'));
    assert_eq!(buffer.char_before(2), Some('α'));
    assert_eq!(buffer.char_before(4), Some('β'));
    buffer.set_cursor(2).unwrap();
    buffer.insert("··").unwrap();
    assert_eq!(buffer.text(), "α··βγ");

    assert!(matches!(
        buffer.set_cursor(1),
        Err(BufferError::NotCharBoundary(1))
    ));
    assert!(matches!(
        buffer.delete(Span { start: 0, end: 1 }),
        Err(BufferError::NotCharBoundary(1))
    ));
}

#[test]
fn multi_level_undo_and_redo_replay_every_command() {
    let mut buffer = Buffer::new("hello");
    buffer.set_cursor(5).unwrap();
    buffer.insert(" world").unwrap();
    buffer.set_cursor(0).unwrap();
    buffer.insert(">> ").unwrap();
    buffer.delete(Span { start: 0, end: 3 }).unwrap();
    assert_eq!(buffer.text(), "hello world");
    assert_eq!(buffer.undo_depth(), 3);

    assert!(buffer.undo());
    assert_eq!(buffer.text(), ">> hello world");
    assert!(buffer.undo());
    assert_eq!(buffer.text(), "hello world");
    assert!(buffer.undo());
    assert_eq!(buffer.text(), "hello");
    assert!(!buffer.undo());
    assert!(buffer.can_redo());

    assert!(buffer.redo());
    assert_eq!(buffer.text(), "hello world");
    assert!(buffer.redo());
    assert_eq!(buffer.text(), ">> hello world");
    assert!(buffer.redo());
    assert_eq!(buffer.text(), "hello world");
    assert!(!buffer.redo());
}

#[test]
fn a_grouped_replacement_undoes_as_one_command() {
    let mut buffer = Buffer::new("one two");
    buffer.begin_command();
    buffer.delete_at(Span { start: 0, end: 3 }).unwrap();
    buffer.insert_at(0, "ONE").unwrap();
    buffer.end_command();
    assert_eq!(buffer.text(), "ONE two");
    assert_eq!(buffer.undo_depth(), 1);

    assert!(buffer.undo());
    assert_eq!(buffer.text(), "one two");
    assert_eq!(buffer.undo_depth(), 0);
}

#[test]
fn a_new_edit_clears_the_redo_stack() {
    let mut buffer = Buffer::new("");
    buffer.insert("a").unwrap();
    buffer.insert("b").unwrap();
    buffer.undo();
    assert!(buffer.can_redo());
    buffer.insert("c").unwrap();
    assert!(!buffer.can_redo());
    assert_eq!(buffer.text(), "ac");
}

#[test]
fn line_arithmetic_handles_utf8_and_trailing_newlines() {
    let buffer = Buffer::new("αβ\nγ\n\nδ");
    assert_eq!(buffer.line_count(), 4);
    assert_eq!(buffer.line_of(5), 2);
    assert_eq!(buffer.line_number_bounds(2), Some(Span { start: 5, end: 8 }));
    assert_eq!(buffer.line_number_bounds(4), Some(Span { start: 9, end: 11 }));
    assert_eq!(buffer.full_line_bounds(0), (0, 5));
    assert_eq!(buffer.line_bounds(5), (5, 7));
    assert_eq!(buffer.slice(Span { start: 0, end: 4 }).unwrap(), "αβ");
}

#[test]
fn deleting_ahead_of_dot_shifts_dot() {
    let mut buffer = Buffer::new("0123456789");
    buffer.set_dot(Span { start: 6, end: 8 }).unwrap();
    buffer.delete(Span { start: 0, end: 2 }).unwrap();
    assert_eq!(buffer.dot(), Span { start: 4, end: 6 });
    assert_eq!(buffer.text(), "23456789");
}

#[test]
fn large_buffers_survive_many_edits_at_the_front() {
    let mut buffer = Buffer::new(&"line\n".repeat(2000));
    for index in 0..200 {
        buffer.set_cursor(0).unwrap();
        buffer.insert(&format!("{index:03} ")).unwrap();
    }
    assert!(buffer.text().starts_with("199 198 "));
    assert_eq!(buffer.line_count(), 2000);
    for _ in 0..200 {
        assert!(buffer.undo());
    }
    assert_eq!(buffer.text(), "line\n".repeat(2000));
}
