//! Host tests: the `/mnt/acme` 9P2000 filesystem, addresses, data writes
//! and the acme event stream.

use std::io::{self, Read, Write};

use acme::fs::format_event_line;
use acme::{AcmeFs, parse_event_line};
use r9_9p::{Msg, NOFID, Stat, serve};
use r9_draw::geom::Rectangle;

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

fn talk(fs: &mut AcmeFs, requests: &[Msg]) -> Vec<Msg> {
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

fn fs() -> AcmeFs {
    AcmeFs::new(Rectangle::from_coords(0, 0, 1000, 700))
}

#[test]
fn new_allocates_a_window_with_the_acme_files() {
    let mut fs = fs();
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["new"]),
            walk(3, 1, 2, &["body"]),
            open(4, 2, r9_9p::ORDWR),
            write(5, 2, "hello from the new window\n"),
            read(6, 2, 0, 64),
            walk(7, 1, 3, &["tag"]),
            open(8, 3, r9_9p::OREAD),
            read(9, 3, 0, 64),
        ],
    );
    assert!(matches!(replies[2], Msg::Rwalk { .. }));
    assert!(matches!(replies[3], Msg::Rwalk { .. }));
    assert_eq!(rread(&replies[6]), b"hello from the new window\n".to_vec());
    assert!(String::from_utf8_lossy(&rread(&replies[9])).contains("Del Snarf"));
    assert_eq!(fs.docs.len(), 1);
    assert_eq!(fs.docs[&1].body.as_str(), "hello from the new window\n");
}

#[test]
fn the_root_index_and_window_directories_list_the_tree() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "body\n", None);
    let _ = fs.alloc_window("/tmp/second", "second\n", None);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            attach(2, 9),
            open(3, 0, r9_9p::OREAD),
            read(4, 0, 0, 8192),
            walk(5, 9, 1, &["index"]),
            open(6, 1, r9_9p::OREAD),
            read(7, 1, 0, 512),
            walk(8, 9, 2, &["1"]),
            open(9, 2, r9_9p::OREAD),
            read(10, 2, 0, 8192),
        ],
    );
    let root = stat_names(&rread(&replies[4]));
    for want in ["index", "log", "cons", "new", "1", "2"] {
        assert!(root.contains(&String::from(want)), "{root:?}");
    }
    let index = String::from_utf8(rread(&replies[7])).unwrap();
    assert!(index.contains("1"), "{index}");
    assert!(index.contains("/tmp/second"), "{index}");
    let window = stat_names(&rread(&replies[10]));
    for want in ["ctl", "tag", "body", "addr", "data", "xdata", "event", "errors"] {
        assert!(window.contains(&String::from(want)), "{window:?}");
    }
}

#[test]
fn addr_selects_and_data_replaces_a_range() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "alpha\nbeta\ngamma\n", None);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "addr"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "2"),
            read(5, 1, 0, 64),
            walk(6, 0, 2, &["1", "data"]),
            open(7, 2, r9_9p::ORDWR),
            read(8, 2, 0, 64),
            write(9, 2, "BETA\n"),
            walk(10, 0, 3, &["1", "body"]),
            open(11, 3, r9_9p::OREAD),
            read(12, 3, 0, 64),
        ],
    );
    assert_eq!(rread(&replies[5]), b"          6          11 ".to_vec());
    assert_eq!(rread(&replies[8]), b"beta\ngamma\n".to_vec());
    assert_eq!(rread(&replies[12]), b"alpha\nBETA\ngamma\n".to_vec());
    assert_eq!(fs.docs[&1].body.as_str(), "alpha\nBETA\ngamma\n");
}

#[test]
fn xdata_reads_and_writes_only_the_address() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "alpha\nbeta\n", None);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "addr"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "#0,#5"),
            walk(5, 0, 2, &["1", "xdata"]),
            open(6, 2, r9_9p::ORDWR),
            read(7, 2, 0, 64),
            write(8, 2, "ALPHA"),
            walk(9, 0, 3, &["1", "body"]),
            open(10, 3, r9_9p::OREAD),
            read(11, 3, 0, 64),
        ],
    );
    assert_eq!(rread(&replies[7]), b"alpha".to_vec());
    assert_eq!(rread(&replies[11]), b"ALPHA\nbeta\n".to_vec());
}

#[test]
fn body_writes_emit_events_and_event_writes_dispatch() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "", None);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "body"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "hello"),
            walk(5, 0, 2, &["1", "event"]),
            open(6, 2, r9_9p::OREAD),
            read(7, 2, 0, 256),
            walk(8, 0, 3, &["1", "event"]),
            open(9, 3, r9_9p::ORDWR),
            write(10, 3, "Mx0 0 0 4 Del\n"),
        ],
    );
    let event = String::from_utf8(rread(&replies[7])).unwrap();
    assert_eq!(event, "Mi0 0 0 5 hello\n");
    assert!(fs.docs.is_empty(), "the Del event closed the window");
    assert!(matches!(replies[10], Msg::Rwrite { .. }));
}

#[test]
fn tag_commands_control_the_window() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "text\n", None);
    fs.docs.get_mut(&1).unwrap().dirty = true;
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "tag"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "Put\n"),
            walk(5, 0, 2, &["1", "ctl"]),
            open(6, 2, r9_9p::ORDWR),
            write(7, 2, "dirty\nname /tmp/renamed\n"),
            read(8, 2, 0, 256),
            write(9, 2, "clean\n"),
            read(10, 2, 0, 256),
        ],
    );
    assert!(!fs.docs[&1].dirty || fs.docs[&1].path == "/tmp/renamed");
    assert_eq!(fs.docs[&1].path, "/tmp/renamed");
    let first = String::from_utf8(rread(&replies[8])).unwrap();
    assert_eq!(first.split_whitespace().next(), Some("1"));
    assert_eq!(first.split_whitespace().nth(4), Some("1"));
    assert!(first.contains(" r9-mono"), "{first}");
    let second = String::from_utf8(rread(&replies[10])).unwrap();
    assert_eq!(second.split_whitespace().nth(4), Some("0"), "{second}");
}

#[test]
fn tag_del_and_ctl_del_close_windows() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "one\n", None);
    let _ = fs.alloc_window("", "two\n", None);
    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["2", "tag"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "Del\n"),
        ],
    );
    assert!(!fs.docs.contains_key(&2));
    assert_eq!(fs.layout.pane_count(), 1);
    talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "delete\n"),
        ],
    );
    assert!(fs.docs.is_empty());
}

#[test]
fn event_and_addr_lines_round_trip() {
    let line = format_event_line('M', 'x', 12, 17, 1, "Look main.rs");
    assert_eq!(line, "Mx12 17 1 12 Look main.rs\n");
    let parsed = parse_event_line(&line).unwrap();
    assert_eq!(parsed.0, 'M');
    assert_eq!(parsed.1, 'x');
    assert_eq!((parsed.2, parsed.3, parsed.4), (12, 17, 1));
    assert_eq!(parsed.5, "Look main.rs");
    assert!(
        acme::eval_address(&acme::TextBuf::from_text("a\nb\n"), acme::RuneRange::caret(0), "0,$")
            .is_ok()
    );
}

#[test]
fn look_opens_a_file_and_jumps_to_a_line() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "", None);
    let dir = std::env::temp_dir();
    let path = dir.join(format!("acme-look-{}.txt", std::process::id()));
    std::fs::write(&path, "first\nsecond\nthird\n").unwrap();
    let token = format!("{}:2", path.display());
    fs.look(1, &token);
    assert_eq!(fs.docs.len(), 2);
    let opened = fs.docs.values().find(|doc| doc.path.ends_with(".txt")).unwrap();
    assert_eq!(opened.body.as_str(), "first\nsecond\nthird\n");
    assert_eq!(fs.layout.focused(), Some(opened.id));
    assert_eq!(opened.sel.q0, 6);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn appending_to_tag_keeps_text_and_unknown_walks_fail() {
    let mut fs = fs();
    let _ = fs.alloc_window("", "body\n", None);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["1", "tag"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, "extra words"),
            read(5, 1, 0, 128),
            walk(6, 0, 2, &["nope"]),
        ],
    );
    let tag = String::from_utf8(rread(&replies[5])).unwrap();
    assert!(tag.contains("extra words"), "{tag}");
    assert!(matches!(&replies[6], Msg::Rerror { .. }));
}
