//! Host tests: per-window `/dev/mouse` delivery through the native windev 9P server.

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use r9_9p::{Msg, NOFID, VERSION, read_message, write_message};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{MOUSE_PACKET_LEN, MouseEvent, parse_mouse_packet};
use rio::windev::{WinDevNotice, WinDevShared, serve_window_dev};

const WAIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(150);

struct Client {
    out: io::PipeWriter,
    replies: Receiver<Msg>,
    notices: Receiver<WinDevNotice>,
    shared: Arc<WinDevShared>,
    server: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    next_tag: u16,
}

impl Client {
    fn new() -> Self {
        let (c_read, s_write) = io::pipe().unwrap();
        let (s_read, c_write) = io::pipe().unwrap();
        let shared = Arc::new(WinDevShared::new(
            3,
            "win.3".into(),
            Rectangle::from_coords(0, 0, 200, 100),
            "rc 3".into(),
            Arc::new(Mutex::new(Vec::new())),
        ));
        let (ntx, notices) = mpsc::channel();
        let srv = Arc::clone(&shared);
        let ntx = Mutex::new(ntx);
        let server = std::thread::spawn(move || {
            let _ = serve_window_dev(s_read, s_write, srv, move |n| {
                let _ = ntx.lock().unwrap().send(n);
            });
        });
        let (rtx, replies) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut c_read = c_read;
            while let Ok(Some(raw)) = read_message(&mut c_read, 65_536) {
                let Some((msg, _)) = Msg::decode(&raw) else { break };
                if rtx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            out: c_write,
            replies,
            notices,
            shared,
            server: Some(server),
            reader: Some(reader),
            next_tag: 100,
        };
        client.send(&Msg::Tversion { tag: 0xffff, msize: 16384, version: VERSION.to_vec() });
        assert!(matches!(client.reply(), Msg::Rversion { .. }));
        client.send(&Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: vec![],
        });
        assert!(matches!(client.reply(), Msg::Rattach { .. }));
        client
    }

    fn tag(&mut self) -> u16 {
        self.next_tag += 1;
        self.next_tag
    }

    fn send(&mut self, msg: &Msg) {
        let mut buf = vec![0u8; msg.encoded_size().unwrap()];
        let n = msg.encode_into(&mut buf).unwrap();
        write_message(&mut self.out, &buf[..n]).unwrap();
        self.out.flush().unwrap();
    }

    fn reply(&self) -> Msg {
        self.replies.recv_timeout(WAIT).expect("9P reply")
    }

    fn quiet(&self) {
        match self.replies.recv_timeout(QUIET) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("unexpected reply {other:?}"),
        }
    }

    fn open_mouse(&mut self, fid: u32) {
        let tag = self.tag();
        self.send(&Msg::Twalk { tag, fid: 1, newfid: fid, wname: vec![b"mouse".to_vec()] });
        assert!(matches!(self.reply(), Msg::Rwalk { .. }));
        let tag = self.tag();
        self.send(&Msg::Topen { tag, fid, mode: 0 });
        assert!(matches!(self.reply(), Msg::Ropen { .. }));
    }

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        self.send(&Msg::Tclunk { tag, fid });
        assert_eq!(self.reply(), Msg::Rclunk { tag });
    }

    fn start_read(&mut self, fid: u32, count: u32) -> u16 {
        let tag = self.tag();
        self.send(&Msg::Tread { tag, fid, offset: 0, count });
        tag
    }

    fn read(&mut self, fid: u32, count: u32) -> Vec<u8> {
        let tag = self.start_read(fid, count);
        match self.reply() {
            Msg::Rread { tag: t, data } if t == tag => data,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn read_record(&mut self, fid: u32) -> MouseEvent {
        let mut rec = Vec::new();
        while rec.len() < MOUSE_PACKET_LEN {
            let chunk = self.read(fid, (MOUSE_PACKET_LEN - rec.len()) as u32);
            assert!(!chunk.is_empty());
            rec.extend_from_slice(&chunk);
        }
        parse_mouse_packet(&rec).unwrap()
    }

    // Read records until a read would block.
    fn drain(&mut self, fid: u32) -> Vec<MouseEvent> {
        let mut out = Vec::new();
        loop {
            let tag = self.start_read(fid, MOUSE_PACKET_LEN as u32);
            match self.replies.recv_timeout(QUIET) {
                Ok(Msg::Rread { tag: t, data }) if t == tag => {
                    out.push(parse_mouse_packet(&data).unwrap());
                }
                Err(RecvTimeoutError::Timeout) => {
                    let ftag = self.tag();
                    self.send(&Msg::Tflush { tag: ftag, oldtag: tag });
                    assert_eq!(self.reply(), Msg::Rflush { tag: ftag });
                    return out;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let (_, dead) = io::pipe().unwrap();
        drop(std::mem::replace(&mut self.out, dead));
        if let Some(h) = self.server.take() {
            let _ = h.join();
        }
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

fn m(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

#[test]
fn irregular_chunked_reads_reassemble_exact_records() {
    let mut c = Client::new();
    c.open_mouse(2);
    let events: Vec<MouseEvent> = (0..6).map(|i| m(i, i * 2, i % 2, i as u32)).collect();
    let mut expect = Vec::new();
    for ev in &events {
        c.shared.push_mouse(ev);
        expect.extend_from_slice(&ev.encode_49b());
    }
    let mut got = Vec::new();
    for count in [1u32, 7, 48, 49, 50, 97, 49, 49, 49, 49] {
        if got.len() == expect.len() {
            break;
        }
        let chunk = c.read(2, count);
        assert!(chunk.len() <= count as usize);
        assert!(!chunk.is_empty());
        let before = got.len() % MOUSE_PACKET_LEN;
        assert!(before + chunk.len() <= MOUSE_PACKET_LEN, "read crossed a record boundary");
        got.extend_from_slice(&chunk);
    }
    assert_eq!(got, expect);
}

#[test]
fn motion_with_same_held_state_coalesces_to_latest() {
    let mut c = Client::new();
    c.open_mouse(2);
    for i in 0..20 {
        c.shared.push_mouse(&m(i, i, 0, i as u32));
    }
    assert_eq!(c.drain(2), vec![m(19, 19, 0, 19)]);
}

#[test]
fn button_edges_are_never_coalesced_under_backlog() {
    let mut c = Client::new();
    c.open_mouse(2);
    let mut sent = Vec::new();
    for i in 0..10 {
        sent.push(m(i, 0, 1, 2 * i as u32));
        sent.push(m(i, 0, 0, 2 * i as u32 + 1));
    }
    for ev in &sent {
        c.shared.push_mouse(ev);
    }
    c.shared.push_mouse(&m(50, 50, 0, 99));
    let got = c.drain(2);
    assert_eq!(&got[..20], &sent[..]);
    assert_eq!(got[20], m(50, 50, 0, 99));
}

#[test]
fn wheel_pairs_survive_backlog() {
    let mut c = Client::new();
    c.open_mouse(2);
    for i in 0..10 {
        c.shared.push_mouse(&m(0, 0, 1, i));
        c.shared.push_mouse(&m(0, 0, 0, i));
    }
    c.shared.push_mouse(&m(5, 5, 8, 100));
    c.shared.push_mouse(&m(5, 5, 0, 101));
    c.shared.push_mouse(&m(5, 5, 16, 102));
    c.shared.push_mouse(&m(5, 5, 0, 103));
    let got = c.drain(2);
    let tail: Vec<i32> = got[got.len() - 4..].iter().map(|e| e.buttons).collect();
    assert_eq!(tail, vec![8, 0, 16, 0]);
}

#[test]
fn release_is_delivered_under_saturation() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.shared.push_mouse(&m(1, 1, 1, 0));
    for i in 0..300 {
        c.shared.push_mouse(&m(1, 1, if i % 2 == 0 { 3 } else { 1 }, i));
    }
    c.shared.push_mouse(&m(1, 1, 0, 999));
    let got = c.drain(2);
    assert!(got.len() <= 128);
    assert_eq!(got.last().unwrap().buttons, 0);
}

#[test]
fn overflow_resets_to_neutral_plus_latest_resize_and_waits_for_neutral() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.shared.set_window_state(Rectangle::from_coords(0, 0, 300, 150), true, false);
    for i in 0..200 {
        c.shared.push_mouse(&m(7, 8, if i % 2 == 0 { 4 } else { 5 }, i));
    }
    c.shared.push_mouse(&m(10, 10, 4, 501));
    let got = c.drain(2);
    assert_eq!(got.len(), 2, "pre-overflow records must be dropped whole: {got:?}");
    assert_eq!(got[0], m(7, 8, 0, got[0].msec));
    assert!(got[1].resized);
    assert_eq!(got[1].xy, Point::new(0, 0));
    c.shared.push_mouse(&m(11, 11, 0, 502));
    c.shared.push_mouse(&m(11, 11, 4, 503));
    let after = c.drain(2);
    assert_eq!(after.last().unwrap().buttons, 4);
}

#[test]
fn blocked_reader_wakes_on_push() {
    let mut c = Client::new();
    c.open_mouse(2);
    let tag = c.start_read(2, 49);
    c.quiet();
    c.shared.push_mouse(&m(3, 4, 0, 5));
    match c.reply() {
        Msg::Rread { tag: t, data } => {
            assert_eq!(t, tag);
            assert_eq!(parse_mouse_packet(&data).unwrap(), m(3, 4, 0, 5));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn flushed_read_consumes_nothing_and_tag_can_be_reused() {
    let mut c = Client::new();
    c.open_mouse(2);
    let tag = c.start_read(2, 49);
    c.quiet();
    c.send(&Msg::Tflush { tag: 50, oldtag: tag });
    assert_eq!(c.reply(), Msg::Rflush { tag: 50 });
    c.shared.push_mouse(&m(1, 2, 0, 3));
    c.quiet();
    c.send(&Msg::Tread { tag, fid: 2, offset: 0, count: 49 });
    match c.reply() {
        Msg::Rread { tag: t, data } => {
            assert_eq!(t, tag);
            assert_eq!(parse_mouse_packet(&data).unwrap(), m(1, 2, 0, 3));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn reopen_starts_clean_without_stale_replay_or_phantom_press() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.shared.push_mouse(&m(1, 1, 0, 1));
    c.shared.push_mouse(&m(1, 1, 1, 2));
    let _ = c.read(2, 10);
    c.clunk(2);
    c.open_mouse(3);
    c.shared.push_mouse(&m(2, 2, 1, 3));
    c.shared.push_mouse(&m(3, 3, 0, 4));
    assert_eq!(c.read_record(3), m(3, 3, 0, 4));
    assert!(c.drain(3).is_empty());
}

#[test]
fn multiple_opens_keep_partial_records_per_fid() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.open_mouse(3);
    let a = m(1, 1, 1, 1);
    let b = m(1, 1, 0, 2);
    c.shared.push_mouse(&a);
    c.shared.push_mouse(&b);
    let head = c.read(2, 10);
    assert_eq!(head, a.encode_49b()[..10].to_vec());
    assert_eq!(c.read(3, 49), b.encode_49b().to_vec());
    assert_eq!(c.read(2, 49), a.encode_49b()[10..].to_vec());
}

#[test]
fn blocked_reader_on_one_fid_does_not_block_another() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.open_mouse(3);
    let a = m(4, 4, 0, 1);
    c.shared.push_mouse(&a);
    assert_eq!(c.read(3, 5), a.encode_49b()[..5].to_vec());
    let blocked = c.start_read(2, 49);
    c.quiet();
    assert_eq!(c.read(3, 49), a.encode_49b()[5..].to_vec());
    c.send(&Msg::Tflush { tag: 60, oldtag: blocked });
    assert_eq!(c.reply(), Msg::Rflush { tag: 60 });
}

#[test]
fn clunk_discards_that_fids_partial_record() {
    let mut c = Client::new();
    c.open_mouse(2);
    c.open_mouse(3);
    let a = m(1, 1, 0, 1);
    let b = m(2, 2, 1, 2);
    c.shared.push_mouse(&a);
    c.shared.push_mouse(&b);
    let _ = c.read(2, 20);
    c.clunk(2);
    assert_eq!(c.read(3, 49), b.encode_49b().to_vec());
    assert!(c.drain(3).is_empty());
}

#[test]
fn notices_track_mouse_opens_separately_from_raw_cons() {
    let mut c = Client::new();
    let tag = c.tag();
    c.send(&Msg::Twalk { tag, fid: 1, newfid: 9, wname: vec![b"consctl".to_vec()] });
    assert!(matches!(c.reply(), Msg::Rwalk { .. }));
    let tag = c.tag();
    c.send(&Msg::Topen { tag, fid: 9, mode: 2 });
    assert!(matches!(c.reply(), Msg::Ropen { .. }));
    let tag = c.tag();
    c.send(&Msg::Twrite { tag, fid: 9, offset: 0, data: b"rawon".to_vec() });
    assert!(matches!(c.reply(), Msg::Rwrite { .. }));
    let next = || c.notices.recv_timeout(WAIT).unwrap();
    assert_eq!(next(), WinDevNotice::GuiChanged { win_id: 3, active: true });
    assert!(!c.shared.is_mouse_open());

    c.open_mouse(2);
    c.open_mouse(4);
    assert!(c.shared.is_mouse_open());
    assert_eq!(c.notices.recv_timeout(WAIT).unwrap(), WinDevNotice::MouseChanged { win_id: 3, open: true });
    c.clunk(2);
    assert!(c.shared.is_mouse_open());
    c.clunk(4);
    assert!(!c.shared.is_mouse_open());
    assert!(c.shared.is_gui_active());
    assert_eq!(c.notices.recv_timeout(WAIT).unwrap(), WinDevNotice::MouseChanged { win_id: 3, open: false });
    c.clunk(9);
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::GuiChanged { win_id: 3, active: false }
    );
    assert!(c.notices.recv_timeout(QUIET).is_err());
}

#[test]
fn version_reset_releases_open_mouse_fids() {
    let mut c = Client::new();
    c.open_mouse(2);
    assert!(c.shared.is_mouse_open());
    c.send(&Msg::Tversion { tag: 0xffff, msize: 16384, version: VERSION.to_vec() });
    assert!(matches!(c.reply(), Msg::Rversion { .. }));
    assert!(!c.shared.is_mouse_open());
}
