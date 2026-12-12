use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use r9_waybridge::rio_bridge::{FsRioHost, Rect, RioHost};

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("r9-waybridge-fs-{}-{nanos}", std::process::id()))
}

#[test]
fn fs_host_writes_mounted_wsys_draw_and_snarf_files() {
    let root = temp_root();
    fs::create_dir_all(root.join("wsys").join("new")).unwrap();
    fs::create_dir_all(root.join("wsys").join("42")).unwrap();
    fs::create_dir_all(root.join("draw")).unwrap();
    fs::write(root.join("wsys").join("new").join("winid"), b"42\n").unwrap();
    fs::write(root.join("wsys").join("42").join("wctl"), b"r 96 80 304 260\n").unwrap();
    fs::write(root.join("wsys").join("42").join("mouse"), b"").unwrap();
    fs::write(root.join("wsys").join("42").join("cons"), b"").unwrap();
    fs::write(root.join("draw").join("data"), b"").unwrap();
    fs::write(root.join("snarf"), b"").unwrap();

    let mut host = FsRioHost::new(&root);
    assert_eq!(host.alloc_window(200, 150).unwrap(), 42);
    host.wctl(42, "label Firefox (Linux)").unwrap();
    host.wctl(42, "resize -dx 208 -dy 180").unwrap();
    host.draw(42, b"ydv").unwrap();
    host.set_snarf("hello").unwrap();

    let wctl = fs::read_to_string(root.join("wsys").join("42").join("wctl")).unwrap();
    assert_eq!(wctl, "r 96 80 304 260\nlabel Firefox (Linux)\nresize -dx 208 -dy 180\n");
    assert_eq!(fs::read(root.join("draw").join("data")).unwrap(), b"ydv");
    assert_eq!(fs::read_to_string(root.join("snarf")).unwrap(), "hello");
    assert_eq!(host.window_rect(42).unwrap(), Some(Rect::from_coords(96, 80, 304, 260)));
    assert_eq!(host.root(), root.as_path());

    drop(host);
    let _ = fs::remove_dir_all(root);
}
