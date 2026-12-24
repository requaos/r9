//! Host tests: the `/dev/wsys` wire, the window manager and the
//! compositor, all through the landed `r9-9p` server.

use std::io::{self, Read, Write};

use r9_9p::{
    COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, Stat, VERSION_EXTENDED, decode_ext_msg,
    encode_ext_msg, serve,
};
use r9_draw::geom::Rectangle;
use r9_draw::input::{MouseEvent, parse_mouse_packet};
use rio::wsys::{CaptureTransport, Compositor};
use rio::{WsysFs, parse_wctl};

#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.inbox.len() - self.at);
        buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outbox.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn wire(requests: &[Msg]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for request in requests {
        bytes.extend_from_slice(&request.to_vec().expect("request encodes"));
    }
    bytes
}

fn talk(fs: &mut WsysFs, requests: &[Msg]) -> Vec<Msg> {
    let mut conn = Duplex { inbox: wire(requests), ..Duplex::default() };
    serve(&mut conn, fs).expect("the conversation ends cleanly");
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn talk_ext(fs: &mut WsysFs, requests: &[Msg]) -> Vec<(Msg, Exts)> {
    let mut inbox = Msg::Tversion { tag: 0xffff, msize: 8216, version: VERSION_EXTENDED.to_vec() }
        .to_vec()
        .unwrap();
    for request in requests {
        inbox.extend_from_slice(&encode_ext_msg(request, &Exts::default()).unwrap());
    }
    let mut conn = Duplex { inbox, ..Duplex::default() };
    serve(&mut conn, fs).expect("the extended conversation ends cleanly");
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    let (version, took) = Msg::decode(rest).expect("classic Rversion");
    assert!(matches!(version, Msg::Rversion { .. }));
    rest = &rest[took..];
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let (reply, frame) = decode_ext_msg(&rest[..size]).expect("extended reply");
        replies.push((reply, frame.exts));
        rest = &rest[size..];
    }
    replies
}

fn version(tag: u16) -> Msg {
    Msg::Tversion { tag, msize: 8216, version: b"9P2000".to_vec() }
}

fn attach(tag: u16, fid: u32) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn open(tag: u16, fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag, fid, mode }
}

fn read(tag: u16, fid: u32, offset: i64, count: u32) -> Msg {
    Msg::Tread { tag, fid, offset, count }
}

fn write(tag: u16, fid: u32, data: &str) -> Msg {
    Msg::Twrite { tag, fid, offset: 0, data: data.as_bytes().to_vec() }
}

fn clunk(tag: u16, fid: u32) -> Msg {
    Msg::Tclunk { tag, fid }
}

fn rread(reply: &Msg) -> Vec<u8> {
    match reply {
        Msg::Rread { data, .. } => data.clone(),
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn stat_names(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (stat, took) = Stat::decode(rest).expect("a whole stat record");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        rest = &rest[took..];
    }
    names
}

#[test]
fn the_root_lists_the_wsys_tree_and_every_window() {
    let mut fs = WsysFs::new(800, 600);
    let replies =
        talk(&mut fs, &[version(0), attach(1, 0), open(2, 0, r9_9p::OREAD), read(3, 0, 0, 8192)]);
    let names = stat_names(&rread(&replies[3]));
    for want in
        ["snarf", "snarfversion", "vdesk", "wsys", "cons", "wctl", "label", "mouse", "window"]
    {
        assert!(names.iter().any(|name| name == want), "root lists {want}: {names:?}");
    }
    assert_eq!(names.iter().filter(|name| name.as_str() == "wsys").count(), 1);
}

#[test]
fn multiple_windows_are_created_by_walk_attach_and_wctl() {
    let mut fs = WsysFs::new(900, 700);
    assert_eq!(fs.wm.windows().len(), 1);

    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            // `/dev/wsys/wsys/new` allocates on the walk.
            walk(2, 0, 1, &["wsys", "new"]),
            // A mount with an aname allocates too.
            Msg::Tattach {
                tag: 3,
                fid: 2,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"new -r 10 20 310 420".to_vec(),
            },
            // And a `wctl new` line.
            walk(4, 0, 3, &["wsys", "1", "wctl"]),
            open(5, 3, r9_9p::ORDWR),
            write(6, 3, "new -r 100 100 500 500\n"),
            clunk(7, 3),
        ],
    );
    assert!(matches!(replies[2], Msg::Rwalk { .. }));
    assert!(matches!(replies[3], Msg::Rattach { .. }));
    assert!(matches!(replies[6], Msg::Rwrite { count, .. } if count > 0));
    assert_eq!(fs.wm.windows().len(), 4);
    let ids: Vec<u32> = fs.wm.windows().keys().copied().collect();
    assert_eq!(ids, vec![1, 2, 3, 4]);
    assert_eq!(fs.wm.window(3).unwrap().rect, Rectangle::from_coords(10, 20, 310, 420));
}

#[test]
fn wctl_moves_resizes_focuses_hides_and_deletes() {
    let mut fs = WsysFs::new(900, 700);
    let _ = fs.wm.alloc_window("second", "");
    assert_eq!(fs.wm.windows().len(), 2);

    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "2", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "resize -r 50 60 350 360\nmove -minx 80 -miny 90\n"),
            read(5, 1, 0, 128),
            write(6, 1, "top\n"),
        ],
    );
    let window = fs.wm.window(2).expect("window 2");
    assert_eq!(window.rect, Rectangle::from_coords(80, 90, 380, 390));
    assert_eq!(rread(&replies[5]), b"r 80 90 380 390\n".to_vec());
    assert_eq!(fs.wm.focused(), Some(2));

    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "hide\n"),
        ],
    );
    assert!(fs.wm.window(1).unwrap().hidden);
    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "unhide\n"),
        ],
    );
    assert!(!fs.wm.window(1).unwrap().hidden);
    assert_eq!(fs.wm.focused(), Some(1));

    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "2", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "delete\n"),
        ],
    );
    assert!(fs.wm.window(2).is_none());
    assert_eq!(fs.wm.focused(), Some(1));
}

#[test]
fn bind_gpu_binds_an_external_surface() {
    let mut fs = WsysFs::new(800, 600);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "bind-gpu 42 640 480\n"),
            write(5, 1, "label Firefox (Linux)\n"),
        ],
    );
    assert!(replies.iter().all(|reply| !matches!(reply, Msg::Rerror { .. })));
    let window = fs.wm.window(1).unwrap();
    assert_eq!(window.gpu_res_id, Some(42));
    assert_eq!((window.gpu_width, window.gpu_height), (640, 480));
    assert_eq!(window.label, "Firefox (Linux)");
    assert!(window.has_gpu());
}

#[test]
fn snarf_is_shared_by_every_window_and_versioned() {
    let mut fs = WsysFs::new(800, 600);
    let _ = fs.wm.alloc_window("second", "");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["snarf"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "cut and paste"),
            clunk(5, 1),
            walk(6, 0, 2, &["wsys", "2", "snarf"]),
            open(7, 2, r9_9p::OREAD),
            read(8, 2, 0, 64),
            walk(9, 0, 3, &["snarfversion"]),
            open(10, 3, r9_9p::OREAD),
            read(11, 3, 0, 32),
        ],
    );
    assert_eq!(rread(&replies[8]), b"cut and paste".to_vec());
    assert_eq!(rread(&replies[11]), b"2\n".to_vec());
    assert_eq!(fs.wm.snarf(), b"cut and paste");
}

#[test]
fn vdesk_reports_and_switches_virtual_desktops() {
    let mut fs = WsysFs::new(1280, 800);
    let _ = fs.wm.alloc_window("second", "");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["vdesk"]),
            open(3, 1, r9_9p::ORDWR),
            read(4, 1, 0, 512),
            write(5, 1, "new local build\nfocus 2\n"),
            read(6, 1, 0, 512),
        ],
    );
    assert_eq!(rread(&replies[4]), b"1 local * 2 - main\n".to_vec());
    let table = String::from_utf8(rread(&replies[6])).unwrap();
    assert!(table.contains("1 local - 2 - main"));
    assert!(table.contains("2 local * 0 - build"));

    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "vdesk 2\n"),
        ],
    );
}

#[test]
fn vdesk_moves_a_window_between_slots() {
    let mut fs = WsysFs::new(1280, 800);
    let _ = fs.wm.alloc_window("second", "");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["vdesk"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "new local build\n"),
            walk(5, 0, 2, &["wsys", "1", "wctl"]),
            open(6, 2, r9_9p::ORDWR),
            write(7, 2, "vdesk 2\n"),
            read(8, 1, 0, 512),
            write(9, 1, "focus 2\n"),
            read(10, 1, 0, 512),
        ],
    );
    assert!(replies.iter().all(|reply| !matches!(reply, Msg::Rerror { .. })), "{replies:?}");
    let table = String::from_utf8(rread(&replies[8])).unwrap();
    assert!(table.contains("1 local * 1 - main"), "{table}");
    assert!(table.contains("2 local - 1 - build"), "{table}");
    let after = String::from_utf8(rread(&replies[10])).unwrap();
    assert!(after.contains("2 local * 1 - build"), "{after}");
    assert_eq!(fs.wm.window(1).unwrap().vdesk_id, 2);
    assert_eq!(fs.wm.visible_windows(), vec![1]);
}

#[test]
fn console_consctl_and_mouse_are_streams() {
    let mut fs = WsysFs::new(800, 600);
    let event =
        MouseEvent { xy: r9_draw::geom::Point::new(12, 34), buttons: 1, msec: 99, resized: false };
    // Another opener holds `mouse`, so the record queues for the later reader.
    fs.wm.window_mut(1).unwrap().open_mouse();
    fs.wm.mouse_event(1, &event);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "cons"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "hello, window\n"),
            read(5, 1, 0, 64),
            walk(6, 0, 2, &["wsys", "1", "consctl"]),
            open(7, 2, r9_9p::ORDWR),
            write(8, 2, "rawon\n"),
            read(9, 2, 0, 64),
            walk(10, 0, 3, &["wsys", "1", "mouse"]),
            open(11, 3, r9_9p::OREAD),
            read(12, 3, 0, 49),
        ],
    );
    assert_eq!(rread(&replies[5]), b"hello, window\n".to_vec());
    assert!(String::from_utf8_lossy(&rread(&replies[9])).contains("rawon"));
    let packet = rread(&replies[12]);
    assert_eq!(packet.len(), 49);
    let parsed = parse_mouse_packet(&packet).unwrap();
    assert_eq!(parsed.xy, event.xy);
    assert_eq!(parsed.buttons, 1);
}

#[test]
fn windows_can_be_removed_by_tremove_and_are_listed_under_wsys() {
    let mut fs = WsysFs::new(800, 600);
    let _ = fs.wm.alloc_window("second", "");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
            walk(5, 0, 2, &["wsys", "2"]),
            Msg::Tremove { tag: 6, fid: 2 },
        ],
    );
    let names = stat_names(&rread(&replies[4]));
    assert!(names.contains(&String::from("1")));
    assert!(names.contains(&String::from("2")));
    assert!(names.contains(&String::from("new")));
    assert!(matches!(replies[6], Msg::Rremove { .. }));
    assert!(fs.wm.window(2).is_none());
}

#[test]
fn a_bad_wctl_verb_is_an_rerror_and_changes_nothing() {
    let mut fs = WsysFs::new(800, 600);
    let before = fs.wm.window(1).unwrap().rect;
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["wsys", "1", "wctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "resize -r 0 0 100 100\nfrobnicate\n"),
        ],
    );
    assert!(
        matches!(&replies[4], Msg::Rerror { ename, .. } if String::from_utf8_lossy(ename).contains("frobnicate"))
    );
    assert_eq!(fs.wm.window(1).unwrap().rect, before);
}

#[test]
fn unknown_walk_names_are_refused() {
    let mut fs = WsysFs::new(800, 600);
    let replies = talk(
        &mut fs,
        &[version(0), attach(1, 0), walk(2, 0, 1, &["nope"]), Msg::Tstat { tag: 3, fid: 0 }],
    );
    assert!(matches!(&replies[2], Msg::Rerror { .. }));
    assert!(matches!(replies[3], Msg::Rstat { .. }));
}

#[test]
fn the_compositor_draws_visible_windows_and_external_surfaces() {
    let mut fs = WsysFs::new(640, 480);
    fs.wm.window_mut(1).unwrap().bind_gpu(7, 320, 200);
    let capture = CaptureTransport::default();
    let mut compositor = Compositor::new(capture.clone(), fs.wm.screen());
    let stats = compositor.compose(&mut fs.wm).unwrap();
    assert_eq!(stats.windows, 1);
    assert_eq!(stats.gpu_surfaces, 1);
    assert!(stats.damaged >= 1);
    assert!(!capture.written().is_empty());
    // Damage is cleared and a second pass draws the window without damage.
    let second = compositor.compose(&mut fs.wm).unwrap();
    assert_eq!(second.damaged, 0);
}

#[test]
fn extended_dialect_reports_volatility_and_serves_vdesk_compound() {
    let mut fs = WsysFs::new(800, 600);
    let mut ops = Vec::new();
    for msg in [
        Msg::Twalk {
            tag: 10,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"vdesk".to_vec()],
        },
        Msg::Topen { tag: 11, fid: FID_CURRENT, mode: r9_9p::OREAD },
        Msg::Tread { tag: 12, fid: FID_CURRENT, offset: 0, count: 512 },
        Msg::Tclunk { tag: 13, fid: FID_CURRENT },
    ] {
        ops.extend_from_slice(&msg.to_vec().unwrap());
    }
    let replies = talk_ext(
        &mut fs,
        &[
            attach(1, 0),
            walk(2, 0, 1, &["vdesk"]),
            open(3, 1, r9_9p::ORDWR),
            walk(4, 0, 2, &["label"]),
            open(5, 2, r9_9p::OREAD),
            Msg::Tcompound { tag: 6, num_ops: 4, op_stream: ops },
            write(7, 1, "new local build\n"),
        ],
    );
    assert_eq!(replies[0].1.qid_volatility.expect("attach volatility").class, 0x80);
    let vol = replies[1].1.qid_volatility.expect("vdesk walk volatility");
    assert_eq!((vol.class, vol.lease_gen), (0x40, 1));
    let vol = replies[2].1.qid_volatility.expect("vdesk open volatility");
    assert_eq!((vol.class, vol.lease_gen, vol.granted_mode), (0x40, 1, 2));
    assert_eq!(
        replies[3].1.qid_volatility.expect("label walk volatility").class,
        0x80
    );
    match &replies[5].0 {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!((*num_completed, *status), (4, COMPOUND_OK));
            let mut rest = result_stream.as_slice();
            let (_, took) = Msg::decode(rest).unwrap();
            rest = &rest[took..];
            let (_, took) = Msg::decode(rest).unwrap();
            rest = &rest[took..];
            let (read, _) = Msg::decode(rest).unwrap();
            assert!(matches!(read, Msg::Rread { data, .. } if data == b"1 local * 1 - main\n"));
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
    // The leased vdesk write queues a revoke after the write reply.
    assert!(matches!(replies[6].0, Msg::Rwrite { .. }));
    assert!(matches!(
        &replies[7].0,
        Msg::TleaseRevoke { tag: 0x8000, qid_path: 4, lease_gen: 2, target_mode: 2, .. }
    ));
}

#[test]
fn the_wctl_parser_accepts_the_plan9_and_r9_verbs() {
    let verbs = parse_wctl(
        "resize -r 0 0 100 100\nmove -minx 5 -miny 6\nhide\nunhide\ncurrent\ntop\nbottom\ndelete\nscroll\nnoscroll\nlabel hello world\nbind-gpu 3 640 480\nvdesk 2\nsticky\nnofocus\nstrut top 28\nnew -r 1 2 3 4\nreload\n",
    )
    .unwrap();
    assert_eq!(verbs.len(), 18);
    assert!(matches!(&verbs[10], rio::WctlVerb::Label(text) if text == "hello world"));
    assert!(matches!(&verbs[15], rio::WctlVerb::Strut { px: 28, .. }));
    assert!(matches!(verbs[17], rio::WctlVerb::Reload));
    assert_eq!(parse_wctl("reload").unwrap(), vec![rio::WctlVerb::Reload]);
    assert!(parse_wctl("bogus").is_err());
}
