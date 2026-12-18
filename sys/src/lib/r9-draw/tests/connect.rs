//! libdraw's `initdisplay` open sequence over a stand-in draw directory:
//! data goes to `<id>/data` when it exists, verbs through the init fd.

use std::fs;
use std::path::PathBuf;

use r9_draw::color::RGBA32;
use r9_draw::damage::DrawFiles;
use r9_draw::display::{DrawTransport, FsDrawTransport};
use r9_draw::geom::Rectangle;
use r9_draw::wire::{self, DrawCtl};

fn draw_dir(tag: &str, with_data: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("r9-draw-connect-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("5")).unwrap();
    let r = Rectangle::from_coords(0, 0, 640, 480);
    let ctl = DrawCtl {
        client_id: 5,
        image_id: 0,
        channel: RGBA32,
        replicated: false,
        rect: r,
        clipr: r,
    };
    fs::write(dir.join("new"), wire::encode_ctl(&ctl).unwrap()).unwrap();
    if with_data {
        fs::write(dir.join("5/data"), b"").unwrap();
    }
    dir
}

#[test]
fn plan9_sequence_writes_data_to_the_data_file_and_verbs_to_the_init_fd() {
    let dir = draw_dir("plan9", true);
    let (mut transport, ctl) = FsDrawTransport::connect_dir(&dir).unwrap();
    assert_eq!(ctl.client_id, 5);
    assert!(transport.verbs_on_ctl(), "the init fd took the 4-byte image-id probe");
    transport.write_all(b"v").unwrap();
    let mut files = transport.draw_files();
    files.write_ctl(5, wire::COMPOSITE_ON.as_bytes()).unwrap();
    assert!(files.write_ctl(5, b"top\n").is_err(), "4 bytes would be an image id");
    assert_eq!(files.read_ctl(5).unwrap().client_id, 5);

    assert_eq!(fs::read(dir.join("5/data")).unwrap(), b"v");
    let new = fs::read(dir.join("new")).unwrap();
    assert_eq!(&new[wire::CTL_LEN..], b"\0\0\0\0composite on\n");
    assert!(!dir.join("5/ctl").exists(), "no second ctl open");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_server_without_data_files_keeps_data_on_new() {
    let dir = draw_dir("nodata", false);
    let (mut transport, _) = FsDrawTransport::connect_dir(&dir).unwrap();
    assert!(!transport.verbs_on_ctl());
    transport.write_all(b"v").unwrap();
    let new = fs::read(dir.join("new")).unwrap();
    assert_eq!(&new[wire::CTL_LEN..], b"v");
    fs::remove_dir_all(dir).unwrap();
}
