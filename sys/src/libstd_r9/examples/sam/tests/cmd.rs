use std::fs;

use sam::{CmdError, run_script};

fn run(text: &str, script: &str) -> (String, String) {
    let (output, state) =
        run_script(&[("f".to_owned(), text.to_owned())], script).expect("script");
    (output, state.text())
}

fn temp_path(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "r9-sam-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn addresses_print_lines_ranges_and_numbers() {
    let text = "one\ntwo\nthree\n";
    assert_eq!(run(text, "2p").0, "two\n");
    assert_eq!(run(text, "1,2p").0, "one\ntwo\n");
    assert_eq!(run(text, "0p").0, "");
    assert_eq!(run(text, "$p").0, "");
    assert_eq!(run(text, "2=").0, "2\n");
    assert_eq!(run(text, "1,2=").0, "1,2\n");
    assert_eq!(run(text, "1p\n/two/p").0, "one\ntwo");
    assert_eq!(run(text, "1+1p").0, "two\n");
    assert_eq!(run(text, "3-1p").0, "two\n");
    assert_eq!(run(text, ".p").0, text);
    assert_eq!(run(text, "2p\n?one?p").0, "two\none");
    assert_eq!(run(text, ",p").0, text);
}

#[test]
fn edits_replace_append_and_insert_at_addresses() {
    assert_eq!(run("one\ntwo\nthree\n", "2d").1, "one\nthree\n");
    assert_eq!(run("one\ntwo\nthree\n", "1cONE\\n").1, "ONE\ntwo\nthree\n");
    assert_eq!(run("one\ntwo\n", "0iHEAD\\n").1, "HEAD\none\ntwo\n");
    assert_eq!(run("one\ntwo\n", "1aTAIL\\n").1, "one\nTAIL\ntwo\n");
    assert_eq!(run("one\ntwo\n", "1,2cALL\\n").1, "ALL\n");
    assert_eq!(run("αβ\n", "1cΩ\\n").1, "Ω\n");
}

#[test]
fn substitute_expands_and_and_capture_groups() {
    assert_eq!(run("foo boo\n", "s/o/0/").1, "f00 b00\n");
    assert_eq!(run("aaabbb\n", "s/(a+)(b+)/[\\2\\1]/").1, "[bbbaaa]\n");
    assert_eq!(run("foo\n", "s/o/0/2").1, "fo0\n");
    assert_eq!(run("a\nb\n", "s/\\n/;/").1, "a;b;");
    assert_eq!(run("abc\n", "s/b/[&]/").1, "a[b]c\n");
}

#[test]
fn move_and_copy_relocate_text() {
    assert_eq!(run("one\ntwo\n", "1m$").1, "two\none\n");
    assert_eq!(run("one\ntwo\n", "1t$").1, "one\ntwo\none\n");
    assert_eq!(run("one\ntwo\n", "2m0").1, "two\none\n");
    assert_eq!(run("one\ntwo\n", "2t0").1, "two\none\ntwo\n");
}

#[test]
fn write_and_edit_round_trip_through_files() {
    let path = temp_path("write");
    let path_text = path.to_string_lossy().into_owned();
    let (output, _) = run("one\ntwo\n", &format!("w {path_text}"));
    assert!(output.contains("wrote"), "{output}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\n");

    let (_, text) = run("ignored\n", &format!("e {path_text}\n2cTWO\\n"));
    assert_eq!(text, "one\nTWO\n");
    fs::remove_file(&path).unwrap();
}

#[test]
fn structural_x_and_y_select_matches_and_gaps() {
    assert_eq!(run("ab 12 cd\n", "x/[a-z]+/p").0, "abcd");
    assert_eq!(run("ab 12 cd\n", "y/[0-9]+/p").0, "ab  cd\n");
    assert_eq!(run("αβ 12 γδ\n", "x/[α-ω]+/p").0, "αβγδ");
}

#[test]
fn global_and_inverse_iterate_lines() {
    let text = "one\ntwo\nthree\n";
    assert_eq!(run(text, "g/o/p").0, "one\ntwo\n");
    assert_eq!(run(text, "v/o/p").0, "three\n");
    assert_eq!(run(text, "g/e/{ p }").0, "one\nthree\n");
    assert_eq!(run(text, "1,2{ p }").0, "one\ntwo\n");
    assert_eq!(run(text, "g/o/s/o/0/").1, "0ne\ntw0\nthree\n");
}

#[test]
fn file_loops_walk_the_buffer_list() {
    let files = [
        ("one.txt".to_owned(), "first\n".to_owned()),
        ("two.txt".to_owned(), "second\n".to_owned()),
    ];
    let (output, _) = run_script(&files, "X/one/p").unwrap();
    assert_eq!(output, "first\n");
    let (output, _) = run_script(&files, "Y/one/p").unwrap();
    assert_eq!(output, "second\n");
    let (output, _) = run_script(&files, "X/.*/=").unwrap();
    assert_eq!(output, "1\n1\n");
}

#[test]
fn capital_b_edits_a_scratch_buffer_only() {
    let (_, text) = run("orig\n", "B 1cSCRATCH\\n");
    assert_eq!(text, "orig\n");
}

#[test]
fn undo_and_redo_walk_the_command_history() {
    let (_, text) = run("one\ntwo\n", "1cX\\n\nu");
    assert_eq!(text, "one\ntwo\n");
    let (_, text) = run("one\ntwo\n", "1cX\\n\nu\nU");
    assert_eq!(text, "X\ntwo\n");
    let (_, text) = run("one\ntwo\n", "1cX\\n\n2cY\\n\nu\nu");
    assert_eq!(text, "one\ntwo\n");
    let (_, text) = run("one\ntwo\n", "1cX\\n\n2cY\\n\nu\nu\nU\nU");
    assert_eq!(text, "X\nY\n");
}

#[test]
fn quit_stops_the_remaining_commands() {
    let (_, text) = run("one\n", "q\n1cNOPE\\n");
    assert_eq!(text, "one\n");
}

#[test]
fn errors_carry_actionable_messages() {
    let error = run_script(&[("f".to_owned(), "one\n".to_owned())], "99p").unwrap_err();
    assert!(matches!(error, CmdError::Address(_)), "{error}");

    let error = run_script(&[("f".to_owned(), "one\n".to_owned())], "/zzz/p").unwrap_err();
    assert!(matches!(error, CmdError::NoMatch(_)), "{error}");

    let error = run_script(&[("f".to_owned(), "one\n".to_owned())], "z").unwrap_err();
    assert!(matches!(error, CmdError::Parse { .. }), "{error}");

    let error = run_script(&[("f".to_owned(), "one\n".to_owned())], "{").unwrap_err();
    assert!(matches!(error, CmdError::Parse { .. }), "{error}");

    let error = run_script(&[], "w").unwrap_err();
    assert!(matches!(error, CmdError::NoFile), "{error}");
}
