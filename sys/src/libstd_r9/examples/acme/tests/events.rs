//! Harvey's event-file handoff over the pipe-served tree: with a window's
//! `event` file open, button 2 and button 3 go to the client, its reads
//! wait for them, and what it writes back acme carries out.

use std::io::{self, PipeReader, PipeWriter};
use std::sync::{Arc, Mutex};

use acme::gpui_view::{AcmeChordOutcome, AcmeGpuiView};
use acme::srv::spawn_server;
use acme::{AcmeFs, TextId};
use r9_9p::{Msg, NOFID, read_message, write_message};
use r9_draw::geom::{Point, Rectangle};
use r9_gpui::{Chord, ChordEvent, px};

struct Client {
    rx: PipeReader,
    tx: PipeWriter,
}

impl Client {
    fn send(&mut self, request: Msg) {
        write_message(&mut self.tx, &request.to_vec().unwrap()).unwrap();
    }

    fn recv(&mut self) -> Msg {
        let bytes = read_message(&mut self.rx, 64 * 1024).unwrap().expect("a reply");
        Msg::decode(&bytes).expect("a whole reply").0
    }

    fn rpc(&mut self, request: Msg) -> Msg {
        self.send(request);
        self.recv()
    }

    fn walk_open(&mut self, tag: u16, newfid: u32, names: &[&str], mode: u8) {
        let wname = names.iter().map(|n| n.as_bytes().to_vec()).collect();
        let reply = self.rpc(Msg::Twalk { tag, fid: 0, newfid, wname });
        assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
        let reply = self.rpc(Msg::Topen { tag, fid: newfid, mode });
        assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
    }
}

fn serve(body: &str) -> (Arc<Mutex<AcmeFs>>, Client, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 800, 600));
    let id = fs.alloc_window("", body, None);
    let fs = Arc::new(Mutex::new(fs));
    let (server_rx, tx) = io::pipe().unwrap();
    let (rx, server_tx) = io::pipe().unwrap();
    spawn_server(fs.clone(), server_rx, server_tx, Box::new(|| {})).unwrap();
    let mut client = Client { rx, tx };
    client.rpc(Msg::Tversion { tag: 0, msize: 8216, version: b"9P2000".to_vec() });
    let reply = client.rpc(Msg::Tattach {
        tag: 1,
        fid: 0,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
    (fs, client, id)
}

fn click(fs: &Arc<Mutex<AcmeFs>>, chord: Chord, t: TextId, col: i32) -> AcmeChordOutcome {
    let mut fs = fs.lock().unwrap();
    let (cw, lh) = fs.layout.metrics();
    let at = fs.layout.text_rect(t).unwrap().min.add(Point::new(col * cw + 2, lh / 2));
    let view = AcmeGpuiView::new(fs.layout.screen());
    let event = ChordEvent {
        chord,
        position: r9_gpui::Point::new(px(at.x as f32), px(at.y as f32)),
        msec: 1,
    };
    view.route_chord(&mut fs, &event)
}

fn read_text(reply: Msg, want_tag: u16) -> String {
    match reply {
        Msg::Rread { tag, data } if tag == want_tag => String::from_utf8(data).unwrap(),
        other => panic!("expected Rread tag {want_tag}, got {other:?}"),
    }
}

#[test]
fn clicks_go_to_the_event_client_and_its_writes_come_back() {
    let (fs, mut client, id) = serve("echo hi\n");
    client.walk_open(2, 1, &["1", "event"], r9_9p::ORDWR);

    // The event read waits; other requests are answered meanwhile.
    client.send(Msg::Tread { tag: 10, fid: 1, offset: 0, count: 8192 });
    client.walk_open(3, 2, &["1", "body"], r9_9p::OREAD);
    let body = client.rpc(Msg::Tread { tag: 11, fid: 2, offset: 0, count: 100 });
    assert_eq!(read_text(body, 11), "echo hi\n");

    let outcome = click(&fs, Chord::Exec, TextId::Body(id), 1);
    assert_eq!(outcome, AcmeChordOutcome::Delivered { win: id });
    assert_eq!(read_text(client.recv(), 10), "MX1 1 2 0 \nMX0 4 0 4 echo\n");
    assert!(fs.lock().unwrap().pending_runs.is_empty(), "acme did not run it");

    assert_eq!(
        click(&fs, Chord::Plumb, TextId::Body(id), 5),
        AcmeChordOutcome::Delivered { win: id }
    );
    let looked = client.rpc(Msg::Tread { tag: 12, fid: 1, offset: 0, count: 8192 });
    assert_eq!(read_text(looked, 12), "ML5 5 2 0 \nML5 7 0 2 hi\n");

    // A builtin in the tag carries flag 1.
    click(&fs, Chord::Exec, TextId::Tag(id), 2);
    let tagged = client.rpc(Msg::Tread { tag: 13, fid: 1, offset: 0, count: 8192 });
    assert_eq!(read_text(tagged, 13), "Mx2 2 3 0 \nMx1 4 0 3 Del\n");

    // Written back, acme does what the click would have done.
    let reply = client.rpc(Msg::Twrite { tag: 14, fid: 1, offset: 0, data: b"MX0 4\n".to_vec() });
    assert!(matches!(reply, Msg::Rwrite { count: 6, .. }), "{reply:?}");
    assert_eq!(
        fs.lock().unwrap().pending_runs.drain(..).collect::<Vec<_>>(),
        [(Some(id), String::from("echo"))]
    );
    let reply = client.rpc(Msg::Twrite { tag: 15, fid: 1, offset: 0, data: b"Mx1 4\n".to_vec() });
    assert!(matches!(reply, Msg::Rwrite { .. }), "{reply:?}");
    assert!(fs.lock().unwrap().docs.is_empty(), "Del closed the window");
}

#[test]
fn reads_return_what_fits_and_keep_the_rest() {
    let (fs, mut client, id) = serve("echo hi\n");
    client.walk_open(2, 1, &["1", "event"], r9_9p::OREAD);
    click(&fs, Chord::Exec, TextId::Body(id), 1);
    let first = client.rpc(Msg::Tread { tag: 3, fid: 1, offset: 0, count: 5 });
    assert_eq!(read_text(first, 3), "MX1 1");
    let rest = client.rpc(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 8192 });
    assert_eq!(read_text(rest, 4), " 2 0 \nMX0 4 0 4 echo\n");
}

#[test]
fn closing_the_event_file_gives_clicks_back_to_acme() {
    let (fs, mut client, id) = serve("echo hi\n");
    client.walk_open(2, 1, &["1", "event"], r9_9p::OREAD);
    assert_eq!(fs.lock().unwrap().docs[&id].event_open, 1);
    assert!(matches!(client.rpc(Msg::Tclunk { tag: 3, fid: 1 }), Msg::Rclunk { .. }));
    assert_eq!(fs.lock().unwrap().docs[&id].event_open, 0);
    let outcome = click(&fs, Chord::Exec, TextId::Body(id), 1);
    assert_eq!(outcome, AcmeChordOutcome::Run { win: Some(id), command: "echo".into() });
    assert!(fs.lock().unwrap().docs[&id].events.is_empty());
}

#[test]
fn a_flushed_event_read_is_never_answered() {
    let (fs, mut client, id) = serve("echo hi\n");
    client.walk_open(2, 1, &["1", "event"], r9_9p::OREAD);
    client.send(Msg::Tread { tag: 7, fid: 1, offset: 0, count: 8192 });
    let reply = client.rpc(Msg::Tflush { tag: 8, oldtag: 7 });
    assert!(matches!(reply, Msg::Rflush { tag: 8 }), "{reply:?}");
    click(&fs, Chord::Exec, TextId::Body(id), 1);
    let next = client.rpc(Msg::Tread { tag: 9, fid: 1, offset: 0, count: 8192 });
    assert_eq!(read_text(next, 9), "MX1 1 2 0 \nMX0 4 0 4 echo\n");
}

#[test]
fn a_malformed_event_write_is_refused() {
    let (_fs, mut client, _id) = serve("echo hi\n");
    client.walk_open(2, 1, &["1", "event"], r9_9p::ORDWR);
    for bad in ["Mx0 0 0 4 Del\n", "Mq0 1\n", "MX0 99\n", "MX0 1"] {
        let reply = client.rpc(Msg::Twrite { tag: 3, fid: 1, offset: 0, data: bad.into() });
        match reply {
            Msg::Rerror { ename, .. } => assert_eq!(ename, b"bad event syntax", "{bad:?}"),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
}
