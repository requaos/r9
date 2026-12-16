//! The `/mnt/acme` tree served on a pipe by a server thread, as acme's
//! commands reach it through their `/mnt/acme` mount.

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use acme::AcmeFs;
use acme::srv::spawn_server;
use r9_9p::{Msg, NOFID, Stat, read_message, write_message};
use r9_draw::geom::Rectangle;

// One duplex end built from two host pipes.
struct End {
    rx: PipeReader,
    tx: PipeWriter,
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.rx.read(buf)
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tx.flush()
    }
}

fn duplex() -> (End, End) {
    let (a_rx, b_tx) = io::pipe().unwrap();
    let (b_rx, a_tx) = io::pipe().unwrap();
    (End { rx: a_rx, tx: a_tx }, End { rx: b_rx, tx: b_tx })
}

fn rpc(client: &mut End, request: Msg) -> Msg {
    write_message(client, &request.to_vec().unwrap()).unwrap();
    let bytes = read_message(client, 64 * 1024).unwrap().expect("a reply");
    Msg::decode(&bytes).expect("a whole reply").0
}

fn rread(reply: Msg) -> Vec<u8> {
    match reply {
        Msg::Rread { data, .. } => data,
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk { tag, fid, newfid, wname: names.iter().map(|n| n.as_bytes().to_vec()).collect() }
}

#[test]
fn the_pipe_served_tree_answers_version_attach_walk_and_read() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 800, 600));
    fs.alloc_window("/tmp/hello", "hello\n", None);
    let fs = Arc::new(Mutex::new(fs));
    let notified = Arc::new(AtomicUsize::new(0));
    let (server_end, mut client) = duplex();
    let seen = notified.clone();
    let server = spawn_server(
        fs.clone(),
        server_end.rx,
        server_end.tx,
        Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();

    let reply =
        rpc(&mut client, Msg::Tversion { tag: 0, msize: 8216, version: b"9P2000".to_vec() });
    assert!(matches!(reply, Msg::Rversion { .. }), "{reply:?}");
    let reply = rpc(
        &mut client,
        Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");

    assert!(matches!(rpc(&mut client, walk(2, 0, 1, &["index"])), Msg::Rwalk { .. }));
    assert!(matches!(rpc(&mut client, Msg::Topen { tag: 3, fid: 1, mode: 0 }), Msg::Ropen { .. }));
    let index = rread(rpc(&mut client, Msg::Tread { tag: 4, fid: 1, offset: 0, count: 512 }));
    assert!(String::from_utf8_lossy(&index).contains("/tmp/hello"));

    assert!(matches!(rpc(&mut client, Msg::Topen { tag: 5, fid: 0, mode: 0 }), Msg::Ropen { .. }));
    let root = rread(rpc(&mut client, Msg::Tread { tag: 6, fid: 0, offset: 0, count: 8192 }));
    let mut names = Vec::new();
    let mut rest = root.as_slice();
    while let Some((stat, took)) = Stat::decode(rest) {
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        rest = &rest[took..];
    }
    for want in ["index", "log", "cons", "new", "1"] {
        assert!(names.contains(&want.to_string()), "{names:?}");
    }

    // A body write through the pipe changes the shared model and wakes the GUI.
    let reply = rpc(
        &mut client,
        Msg::Tattach { tag: 7, fid: 9, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
    assert!(matches!(rpc(&mut client, walk(7, 9, 2, &["1", "body"])), Msg::Rwalk { .. }));
    assert!(matches!(rpc(&mut client, Msg::Topen { tag: 8, fid: 2, mode: 1 }), Msg::Ropen { .. }));
    let reply =
        rpc(&mut client, Msg::Twrite { tag: 9, fid: 2, offset: 0, data: b"more\n".to_vec() });
    assert!(matches!(reply, Msg::Rwrite { count: 5, .. }), "{reply:?}");
    assert_eq!(fs.lock().unwrap().docs[&1].body.as_str(), "hello\nmore\n");
    assert!(notified.load(Ordering::SeqCst) >= 1);

    drop(client);
    server.join().unwrap().unwrap();
}

#[test]
fn cons_writes_land_in_the_errors_window() {
    let fs = Arc::new(Mutex::new(AcmeFs::new(Rectangle::from_coords(0, 0, 800, 600))));
    let (server_end, mut client) = duplex();
    let server = spawn_server(fs.clone(), server_end.rx, server_end.tx, Box::new(|| {})).unwrap();
    rpc(&mut client, Msg::Tversion { tag: 0, msize: 8216, version: b"9P2000".to_vec() });
    rpc(
        &mut client,
        Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() },
    );
    assert!(matches!(rpc(&mut client, walk(2, 0, 1, &["cons"])), Msg::Rwalk { .. }));
    let reply = rpc(&mut client, Msg::Topen { tag: 3, fid: 1, mode: 1 });
    assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
    let reply =
        rpc(&mut client, Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"ls: out\n".to_vec() });
    assert!(matches!(reply, Msg::Rwrite { count: 8, .. }), "{reply:?}");
    {
        let fs = fs.lock().unwrap();
        let errors = fs.docs.values().find(|doc| doc.path == "+Errors").expect("+Errors window");
        assert_eq!(errors.body.as_str(), "ls: out\n");
    }
    drop(client);
    server.join().unwrap().unwrap();
}
