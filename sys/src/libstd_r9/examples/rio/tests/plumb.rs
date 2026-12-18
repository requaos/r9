//! Harvey rio's `wplumb`: the B2 `plumb` message and its send to the plumber's port.

use std::fs;

use rio::plumb::{PlumbPort, message};

#[test]
fn a_selection_goes_as_text_from_rio_with_the_windows_wdir() {
    let m = message("/usr/glenda/src", "wind.c:795", None).unwrap();
    assert_eq!(r9_plumb::pack(&m), b"rio\n\n/usr/glenda/src\ntext\n\n10\nwind.c:795");
}

#[test]
fn a_widened_word_carries_its_click_offset() {
    let m = message("/tmp", "foo.c:12", Some(3)).unwrap();
    assert_eq!(m.lookup("click"), Some(&b"3"[..]));
    assert_eq!(r9_plumb::pack(&m), b"rio\n\n/tmp\ntext\nclick=3\n8\nfoo.c:12");
}

#[test]
fn text_too_large_for_one_9p_write_is_not_sent() {
    assert!(message("/", &"x".repeat(8192 + 24 - 1025), None).is_some());
    assert!(message("/", &"x".repeat(8192 + 24 - 1024), None).is_none());
}

#[test]
fn messages_reach_a_fake_send_file_and_a_missing_plumber_fails_quietly() {
    let dir = std::env::temp_dir().join(format!("rio-plumb-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let send = dir.join("send");
    let mut port = PlumbPort::named(send.to_str().unwrap());

    assert!(port.send(&message("/", "x", None).unwrap()).is_err());
    assert!(!send.exists(), "a rooted port is opened, never created");

    fs::write(&send, b"").unwrap();
    port.send(&message("/n/src", "hello", None).unwrap()).unwrap();
    port.send(&message("/n/src", "a b", Some(1)).unwrap()).unwrap();
    let bytes = fs::read(&send).unwrap();
    let used = b"rio\n\n/n/src\ntext\n\n5\nhello".len();
    let first = r9_plumb::unpack(&bytes[..used]).unwrap();
    assert_eq!((first.src, first.dst, first.wdir), (b"rio".to_vec(), vec![], b"/n/src".to_vec()));
    assert_eq!((first.r#type, first.data), (b"text".to_vec(), b"hello".to_vec()));
    let second = r9_plumb::unpack(&bytes[used..]).unwrap();
    assert_eq!(second.lookup("click"), Some(&b"1"[..]));
    assert_eq!(second.data, b"a b");
    fs::remove_dir_all(&dir).unwrap();
}
