//! Host tests: `/dev/wsys` mouse routing through the bounded queue, per-fid
//! short reads, clunk cleanup, native-mode resize routing and `scroll`.

use std::io::{self, Read, Write};

use r9_9p::{Msg, NOFID, serve};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use rio::{WctlOutcome, WsysFs};
use rio::window::{MouseDelivery, ScrollStep, WindowManager};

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

fn talk(fs: &mut WsysFs, requests: &[Msg]) -> Vec<Msg> {
    let mut inbox = Vec::new();
    for request in requests {
        inbox.extend_from_slice(&request.to_vec().expect("request encodes"));
    }
    let mut conn = Duplex { inbox, ..Duplex::default() };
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

fn version() -> Msg {
    Msg::Tversion { tag: NOTAG, msize: 8216, version: b"9P2000".to_vec() }
}

const NOTAG: u16 = 0xffff;

fn attach() -> Msg {
    Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() }
}

fn walk(fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk { tag: 2, fid, newfid, wname: names.iter().map(|n| n.as_bytes().to_vec()).collect() }
}

fn open(fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag: 3, fid, mode }
}

fn read(fid: u32, count: u32) -> Msg {
    Msg::Tread { tag: 4, fid, offset: 0, count }
}

fn clunk(fid: u32) -> Msg {
    Msg::Tclunk { tag: 5, fid }
}

fn reads(replies: &[Msg]) -> Vec<Vec<u8>> {
    replies
        .iter()
        .filter_map(|reply| match reply {
            Msg::Rread { data, .. } => Some(data.clone()),
            _ => None,
        })
        .collect()
}

fn ev(x: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, 7), buttons, msec: x as u32, resized: false }
}

const HOLDER: u64 = u64::MAX;

// Another opener keeps `mouse` open so records queue before the conversation reads them.
fn hold(fs: &mut WsysFs) {
    fs.wm.window_mut(1).unwrap().open_mouse();
}

fn release(fs: &mut WsysFs) {
    fs.wm.window_mut(1).unwrap().close_mouse(HOLDER);
}

// Press, release, press: three records that never coalesce, queued behind a holder.
fn queue_three(fs: &mut WsysFs) -> Vec<u8> {
    hold(fs);
    let events = [ev(10, 1), ev(20, 0), ev(30, 1)];
    let mut want = Vec::new();
    for event in &events {
        fs.wm.mouse_event(1, event);
        want.extend_from_slice(&event.encode_49b());
    }
    want
}

fn open_mouse(fid: u32) -> [Msg; 2] {
    [walk(0, fid, &["wsys", "1", "mouse"]), open(fid, r9_9p::OREAD)]
}

#[test]
fn short_reads_of_every_size_never_duplicate_bytes() {
    for count in [1u32, 7, 48, 49, 50, 97] {
        let mut fs = WsysFs::new(800, 600);
        let want = queue_three(&mut fs);
        let mut requests = vec![version(), attach()];
        requests.extend(open_mouse(1));
        requests.extend((0..160).map(|_| read(1, count)));
        let got: Vec<u8> = reads(&talk(&mut fs, &requests)).concat();
        assert_eq!(got, want, "count {count}");
    }
}

#[test]
fn mixed_short_reads_resume_the_partial_record() {
    let mut fs = WsysFs::new(800, 600);
    let want = queue_three(&mut fs);
    let mut requests = vec![version(), attach()];
    requests.extend(open_mouse(1));
    requests.extend([1, 7, 48, 49, 50, 97].map(|n| read(1, n)));
    let got = reads(&talk(&mut fs, &requests));
    let lens: Vec<usize> = got.iter().map(Vec::len).collect();
    assert_eq!(lens, vec![1, 7, 41, 49, 49, 0]);
    assert_eq!(got.concat(), want);
}

#[test]
fn two_fids_keep_independent_partial_records() {
    let mut fs = WsysFs::new(800, 600);
    let want = queue_three(&mut fs);
    let mut requests = vec![version(), attach()];
    requests.extend(open_mouse(1));
    requests.extend(open_mouse(2));
    requests.extend([read(1, 10), read(2, 49), read(1, 49), read(2, 49)]);
    let got = reads(&talk(&mut fs, &requests));
    assert_eq!(got[0], want[..10]);
    assert_eq!(got[1], want[49..98]);
    assert_eq!(got[2], want[10..49]);
    assert_eq!(got[3], want[98..147]);
}

#[test]
fn clunk_forgets_the_partial_and_last_clunk_clears_the_queue() {
    let mut fs = WsysFs::new(800, 600);
    let want = queue_three(&mut fs);
    let mut requests = vec![version(), attach()];
    requests.extend(open_mouse(1));
    requests.extend(open_mouse(2));
    requests.extend([read(1, 10), clunk(1), read(2, 49)]);
    let got = reads(&talk(&mut fs, &requests));
    assert_eq!(got[1], want[49..98], "the clunked fid's partial is not handed to another");
    assert_eq!(fs.wm.window(1).unwrap().mouse_opens, 1, "the conversation's fids are clunked");
    release(&mut fs);
    assert!(fs.wm.window(1).unwrap().mouse.is_empty(), "the last close clears");

    let mut fs = WsysFs::new(800, 600);
    queue_three(&mut fs);
    release(&mut fs);
    let mut requests = vec![version(), attach()];
    requests.extend(open_mouse(2));
    requests.push(read(2, 49));
    let got = reads(&talk(&mut fs, &requests));
    assert_eq!(got, vec![Vec::<u8>::new()], "last close discards queued records");
}

#[test]
fn the_wsys_model_queues_resize_records() {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    let id = wm.alloc_window("rc", "-r 10 10 400 300");
    wm.set_geometry(id, Rectangle::from_coords(10, 20, 500, 400));
    assert!(wm.window(id).unwrap().mouse.is_empty(), "no opener, no resize record");
    wm.window_mut(id).unwrap().open_mouse();
    wm.set_geometry(id, Rectangle::from_coords(10, 10, 500, 400));
    let window = wm.window_mut(id).unwrap();
    assert_eq!(window.mouse.len(), 1);
    assert_eq!(window.read_mouse(0, 49)[0], b'r');
}

#[test]
fn native_mode_never_enqueues_into_the_window_queue() {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    wm.set_mouse_delivery(MouseDelivery::Native);
    assert_eq!(wm.mouse_delivery(), MouseDelivery::Native);
    let id = wm.alloc_window("rc", "-r 10 10 400 300");
    wm.set_geometry(id, Rectangle::from_coords(10, 10, 500, 400));
    wm.resize_screen(Rectangle::from_coords(0, 0, 640, 480));
    wm.mouse_event(id, &ev(40, 1));
    assert!(wm.window(id).unwrap().mouse.is_empty());

    let native = WindowManager::native(Rectangle::from_coords(0, 0, 1280, 800));
    assert_eq!(native.mouse_delivery(), MouseDelivery::Native);
}

#[test]
fn the_per_window_scroll_file_reports_lines_per_step() {
    let mut fs = WsysFs::new(800, 600);
    let scroll = |fs: &mut WsysFs| {
        let mut requests = vec![version(), attach()];
        requests.extend([walk(0, 1, &["wsys", "1", "scroll"]), open(1, r9_9p::OREAD), read(1, 64)]);
        reads(&talk(fs, &requests)).concat()
    };
    assert_eq!(fs.wm.scroll_step(), ScrollStep::Lines(1));
    assert_eq!(scroll(&mut fs), b"1\n");
    fs.wm.set_scroll_step(ScrollStep::Lines(3));
    assert_eq!(scroll(&mut fs), b"3\n");
    fs.wm.set_scroll_step(ScrollStep::Page);
    assert_eq!(scroll(&mut fs), b"page\n");

    let replies = talk(
        &mut fs,
        &[version(), attach(), walk(0, 1, &["wsys", "1", "scroll"]), open(1, r9_9p::OWRITE)],
    );
    assert!(matches!(replies.last(), Some(Msg::Rerror { .. })), "scroll is read-only");
}

#[test]
fn a_new_opener_never_sees_records_sent_while_closed() {
    let mut fs = WsysFs::new(800, 600);
    for event in [ev(10, 1), ev(20, 0), ev(30, 1)] {
        fs.wm.mouse_event(1, &event);
    }
    assert!(fs.wm.window(1).unwrap().mouse.is_empty(), "nothing queues while closed");
    let mut requests = vec![version(), attach()];
    requests.extend(open_mouse(1));
    requests.push(read(1, 49));
    assert_eq!(reads(&talk(&mut fs, &requests)), vec![Vec::<u8>::new()]);
}

#[test]
fn wctl_reload_is_accepted_by_the_window_manager_without_mutating_the_window() {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    let id = wm.alloc_window("rc", "-r 10 10 400 300");
    let before = wm.window(id).unwrap().rect;
    let outcome = wm.execute_wctl(id, "reload\n").expect("reload is accepted");
    assert_eq!(outcome, WctlOutcome::default());
    let window = wm.window(id).unwrap();
    assert_eq!(window.rect, before);
    assert_eq!(window.label, "rc");
}
