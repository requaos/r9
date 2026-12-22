//! Host tests: rio windev extended dialect framing, streams, leases, compound
//! metadata reads, desktop event wakeups, and classic 9P2000 fallback.

#![forbid(unsafe_code)]

use std::io::{self, Write as _};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use r9_9p::{
    COMPOUND_EINVAL, COMPOUND_ENOENT, COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, STREAM_CREDIT,
    STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, STREAM_OPEN_WRITE, VERSION, VERSION_EXTENDED,
    decode_ext_msg, encode_ext_msg, read_message, write_message,
};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{MOUSE_PACKET_LEN, MouseEvent, parse_mouse_packet};
use rio::windev::{WinDevNotice, WinDevRegistry, WinDevShared, serve_window_dev, serve_windows};

const WAIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(120);

fn window(id: u32, label: &str) -> Arc<WinDevShared> {
    Arc::new(WinDevShared::new(
        id,
        format!("win.{id}"),
        Rectangle::from_coords(0, 0, 100, 50),
        label.into(),
        Arc::new(Mutex::new(Vec::new())),
    ))
}

fn handle(fid: u32) -> [u8; 8] {
    let mut h = [0u8; 8];
    h[..4].copy_from_slice(&fid.to_le_bytes());
    h
}

fn mouse(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

type Replies = Receiver<(Msg, Exts)>;

fn spawn_ext_server<F>(
    run: F,
) -> (JoinHandle<()>, JoinHandle<()>, io::PipeWriter, Replies, Replies)
where
    F: FnOnce(io::PipeReader, io::PipeWriter) + Send + 'static,
{
    let (mut c_read, s_write) = io::pipe().unwrap();
    let (s_read, mut c_write) = io::pipe().unwrap();
    let server = std::thread::spawn(move || run(s_read, s_write));
    // Version exchange is always a classic 7-byte frame.
    let tversion =
        Msg::Tversion { tag: 0xffff, msize: 16_384, version: VERSION_EXTENDED.to_vec() };
    write_message(&mut c_write, &tversion.to_vec().unwrap()).unwrap();
    c_write.flush().unwrap();
    let raw = read_message(&mut c_read, 16_384).unwrap().expect("classic Rversion");
    let (rversion, took) = Msg::decode(&raw).expect("classic Rversion");
    assert_eq!(took, raw.len());
    assert!(matches!(&rversion, Msg::Rversion { version, .. } if version == VERSION_EXTENDED));

    let (rtx, replies) = mpsc::channel();
    let (ctx, callbacks) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut c_read = c_read;
        while let Ok(Some(raw)) = read_message(&mut c_read, 65_536) {
            let Some((msg, frame)) = decode_ext_msg(&raw) else { break };
            if matches!(msg.kind(), r9_9p::Type::TleaseRevoke) {
                if ctx.send((msg, frame.exts)).is_err() {
                    break;
                }
            } else if rtx.send((msg, frame.exts)).is_err() {
                break;
            }
        }
    });
    (server, reader, c_write, replies, callbacks)
}

struct ExtClient {
    out: io::PipeWriter,
    replies: Receiver<(Msg, Exts)>,
    callbacks: Receiver<(Msg, Exts)>,
    notices: Receiver<WinDevNotice>,
    server: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    tag: u16,
}

impl ExtClient {
    fn from_shared(shared: Arc<WinDevShared>) -> Self {
        let (ntx, notices) = mpsc::channel();
        let (server, reader, out, replies, callbacks) = spawn_ext_server(move |r, w| {
            let _ = serve_window_dev(r, w, shared, move |n| {
                let _ = ntx.send(n);
            });
        });
        Self { out, replies, callbacks, notices, server: Some(server), reader: Some(reader), tag: 100 }
    }

    fn from_registry(registry: WinDevRegistry) -> Self {
        let (ntx, notices) = mpsc::channel();
        let (server, reader, out, replies, callbacks) = spawn_ext_server(move |r, w| {
            let _ = serve_windows(r, w, registry, move |n| {
                let _ = ntx.send(n);
            });
        });
        Self { out, replies, callbacks, notices, server: Some(server), reader: Some(reader), tag: 100 }
    }

    fn send(&mut self, msg: Msg) {
        let frame = encode_ext_msg(&msg, &Exts::default()).expect("extended request");
        write_message(&mut self.out, &frame).unwrap();
        self.out.flush().unwrap();
    }

    fn call(&mut self, msg: Msg) -> (Msg, Exts) {
        self.send(msg);
        self.reply()
    }

    fn tag(&mut self) -> u16 {
        self.tag += 1;
        self.tag
    }

    fn reply(&self) -> (Msg, Exts) {
        self.replies.recv_timeout(WAIT).expect("extended 9P reply")
    }

    fn callback(&self) -> (Msg, Exts) {
        self.callbacks.recv_timeout(WAIT).expect("Tlease_revoke callback")
    }

    fn quiet_replies(&self) {
        match self.replies.recv_timeout(QUIET) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("unexpected reply {other:?}"),
        }
    }

    fn quiet_callbacks(&self) {
        match self.callbacks.recv_timeout(QUIET) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("unexpected callback {other:?}"),
        }
    }

    fn attach(&mut self, fid: u32, win: u32) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: win.to_string().into_bytes(),
        })
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Twalk {
            tag,
            fid,
            newfid,
            wname: names.iter().map(|n| n.as_bytes().to_vec()).collect(),
        })
    }

    fn open(&mut self, fid: u32, mode: u8) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Topen { tag, fid, mode })
    }

    fn read(&mut self, fid: u32, offset: i64, count: u32) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Tread { tag, fid, offset, count })
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Twrite { tag, fid, offset: 0, data: data.to_vec() })
    }

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        assert!(matches!(self.call(Msg::Tclunk { tag, fid }).0, Msg::Rclunk { .. }));
    }

    fn stream(
        &mut self,
        fid: u32,
        stream_id: u32,
        offset: u64,
        count: u32,
        flags: u16,
        data: &[u8],
    ) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(Msg::Tstream {
            tag,
            fid_handle: handle(fid),
            stream_id,
            offset,
            count,
            flags,
            data: data.to_vec(),
        })
    }

    fn compound(&mut self, ops: &[Msg]) -> Msg {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().expect("compound op encodes"));
        }
        let tag = self.tag();
        let (reply, _) = self.call(Msg::Tcompound {
            tag,
            num_ops: ops.len() as u16,
            op_stream,
        });
        reply
    }
}

impl Drop for ExtClient {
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

fn parse_compound(reply: Msg) -> (u16, u16, Vec<Msg>) {
    let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
        panic!("expected Rcompound, got {reply:?}");
    };
    let mut results = Vec::new();
    let mut rest = result_stream.as_slice();
    while !rest.is_empty() {
        let (msg, took) = Msg::decode(rest).expect("compound result frame");
        results.push(msg);
        rest = &rest[took..];
    }
    (num_completed, status, results)
}

#[test]
fn extended_streams_serve_mouse_and_cons_with_credit_and_classic_tread_fallback() {
    let shared = window(3, "rc 3");
    let client_shared = Arc::clone(&shared);
    let mut c = ExtClient::from_shared(shared);

    let (r, exts) = c.attach(1, 3);
    assert!(matches!(r, Msg::Rattach { .. }));
    assert_eq!(exts.qid_volatility.expect("Rattach volatility").class, 0x80);

    let (r, exts) = c.walk(1, 2, &["mouse"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    assert_eq!(exts.qid_volatility.expect("mouse volatility").class, 0x80);
    let (r, exts) = c.open(2, 0);
    assert!(matches!(r, Msg::Ropen { .. }));
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::GuiChanged { win_id: 3, active: true }
    );
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::MouseChanged { win_id: 3, open: true }
    );
    let mark = exts.stream_prio.expect("Ropen marks stream fids");
    assert_eq!(mark >> 30, 2);
    let open_credit = mark & 0x3fff_ffff;
    assert!(open_credit > 0);

    let (r, exts) = c.stream(2, 7, 0, 0, STREAM_OPEN_READ, &[]);
    match r {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!((stream_id, chunk_seq), (7, 0));
            assert!(data.is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }
    let credit = exts.stream_prio.expect("stream open credit") & 0x3fff_ffff;
    assert_eq!(credit, open_credit);

    let event = mouse(12, 34, 1, 99);
    client_shared.push_mouse(&event);
    let (r, exts) =
        c.stream(2, 7, 0, MOUSE_PACKET_LEN as u32, STREAM_DATA, &[]);
    match r {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!(stream_id, 7);
            assert_eq!(chunk_seq, MOUSE_PACKET_LEN as u64);
            assert_eq!(parse_mouse_packet(&data).unwrap(), event);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        exts.stream_prio.expect("stream credit") & 0x3fff_ffff,
        credit - MOUSE_PACKET_LEN as u32
    );

    let (r, exts) = c.stream(2, 7, 0, 0, STREAM_CREDIT, &[]);
    assert!(matches!(r, Msg::Rstream { data, .. } if data.is_empty()));
    assert_eq!(exts.stream_prio.expect("replenished credit") & 0x3fff_ffff, credit);
    let (r, _) = c.stream(2, 7, 0, 0, STREAM_FIN, &[]);
    assert!(matches!(r, Msg::Rstream { data, .. } if data.is_empty()));
    let (r, _) = c.stream(2, 7, 0, 1, STREAM_DATA, &[]);
    assert!(matches!(r, Msg::Rerror { ename, .. } if ename == b"stream is not open"));

    // /dev/cons is a bidirectional stream; writes side-effect as Twrite.
    let (r, _) = c.walk(1, 3, &["cons"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    let (r, exts) = c.open(3, 2);
    assert!(matches!(r, Msg::Ropen { .. }));
    assert!(exts.stream_prio.is_some());
    let (r, exts) = c.stream(3, 9, 0, 0, STREAM_OPEN_WRITE, &[]);
    assert!(matches!(r, Msg::Rstream { data, .. } if data.is_empty()));
    let write_credit = exts.stream_prio.expect("open write credit") & 0x3fff_ffff;
    let (r, exts) = c.stream(3, 9, 0, 2, STREAM_DATA, b"hi");
    assert!(matches!(r, Msg::Rstream { chunk_seq: 2, data, .. } if data.is_empty()));
    assert_eq!(exts.stream_prio.expect("write credit") & 0x3fff_ffff, write_credit - 2);
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::ConsWrite { win_id: 3, text: "hi".into() }
    );
    let (r, _) = c.stream(3, 10, 0, 0, STREAM_OPEN_READ, &[]);
    assert!(matches!(r, Msg::Rstream { .. }));
    client_shared.push_cons_rune('x');
    let (r, _) = c.stream(3, 10, 0, 1, STREAM_DATA, &[]);
    assert!(matches!(r, Msg::Rstream { data, .. } if data == b"x"));

    // Classic Tread still works on an extended session and replies as an
    // extended frame.
    let (r, _) = c.walk(1, 4, &["mouse"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    assert!(matches!(c.open(4, 0).0, Msg::Ropen { .. }));
    let event = mouse(5, 6, 0, 7);
    client_shared.push_mouse(&event);
    let (r, _) = c.read(4, 0, MOUSE_PACKET_LEN as u32);
    match r {
        Msg::Rread { data, .. } => assert_eq!(parse_mouse_packet(&data).unwrap(), event),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn extended_leases_emit_revokes_and_compound_reads_metadata() {
    let registry = WinDevRegistry::new();
    let shared = window(3, "rc 3");
    registry.insert(Arc::clone(&shared));
    let table = "1 local * 2 - desk1\n";
    let map = "screen 100 100\nwin 1 1 0 0 100 100 1\n";
    registry.set_vdesk_snapshots(table.into(), map.into());
    let mut c = ExtClient::from_registry(registry.clone());

    let (r, _) = c.attach(1, 3);
    assert!(matches!(r, Msg::Rattach { .. }) || matches!(r, Msg::Rattach { .. }));

    for (fid, names, path) in [
        (2u32, &["winname"][..], (3u64 << 16) | 2),
        (3, &["wctl"][..], (3u64 << 16) | 5),
        (4, &["scroll"][..], (3u64 << 16) | 11),
        (5, &["wsys", "vdesk"][..], (3u64 << 16) | 17),
        (6, &["wsys", "vdeskmap"][..], (3u64 << 16) | 18),
        (7, &["label"][..], (3u64 << 16) | 9),
    ] {
        let (r, exts) = c.walk(1, fid, names);
        assert!(matches!(r, Msg::Rwalk { .. }), "walk {names:?}");
        let vol = exts.qid_volatility.expect("Rwalk lease TLV");
        assert_eq!((vol.class, vol.lease_gen), (0x40, 1), "{names:?}");
        let (r, exts) = c.open(fid, 0);
        assert!(matches!(r, Msg::Ropen { .. }), "open {names:?}");
        let vol = exts.qid_volatility.expect("Ropen lease TLV");
        assert_eq!((vol.class, vol.lease_gen, vol.granted_mode), (0x40, 1, 1));
        let _ = path;
    }

    // Compound: walk -> open -> read -> clunk on FID_CURRENT returns classic
    // result frames.
    let op = |tag: u16, kind: u8| match kind {
        0 => Msg::Twalk {
            tag,
            fid: 1,
            newfid: FID_CURRENT,
            wname: vec![b"winid".to_vec()],
        },
        1 => Msg::Topen { tag, fid: FID_CURRENT, mode: 0 },
        2 => Msg::Tread { tag, fid: FID_CURRENT, offset: 0, count: 64 },
        _ => Msg::Tclunk { tag, fid: FID_CURRENT },
    };
    let (completed, status, results) =
        parse_compound(c.compound(&[op(10, 0), op(11, 1), op(12, 2), op(13, 3)]));
    assert_eq!((completed, status), (4, COMPOUND_OK));
    assert!(matches!(&results[0], Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    assert!(matches!(results[1], Msg::Ropen { .. }));
    assert!(matches!(&results[2], Msg::Rread { data, .. } if data == b"3\n"));
    assert!(matches!(results[3], Msg::Rclunk { .. }));

    let mut vdesk_ops = Vec::new();
    vdesk_ops.extend_from_slice(&Msg::Twalk {
        tag: 20,
        fid: 1,
        newfid: FID_CURRENT,
        wname: vec![b"wsys".to_vec(), b"vdesk".to_vec()],
    }.to_vec().unwrap());
    vdesk_ops.extend_from_slice(&Msg::Topen { tag: 21, fid: FID_CURRENT, mode: 0 }.to_vec().unwrap());
    vdesk_ops.extend_from_slice(&Msg::Tread { tag: 22, fid: FID_CURRENT, offset: 0, count: 256 }.to_vec().unwrap());
    vdesk_ops.extend_from_slice(&Msg::Tclunk { tag: 23, fid: FID_CURRENT }.to_vec().unwrap());
    let tag = c.tag();
    let (reply, _) = c.call(Msg::Tcompound { tag, num_ops: 4, op_stream: vdesk_ops });
    let (completed, status, results) = parse_compound(reply);
    assert_eq!((completed, status), (4, COMPOUND_OK));
    assert!(matches!(&results[2], Msg::Rread { data, .. } if data == table.as_bytes()));

    // Errors short-circuit with ENOENT and leave no partial results.
    let (completed, status, results) = parse_compound(c.compound(&[
        Msg::Twalk {
            tag: 30,
            fid: 1,
            newfid: FID_CURRENT,
            wname: vec![b"nope".to_vec()],
        },
        Msg::Tclunk { tag: 31, fid: FID_CURRENT },
    ]));
    assert_eq!((completed, status), (0, COMPOUND_ENOENT));
    assert!(results.is_empty());

    // Invalid prefix shape is EINVAL before any side effect.
    let (completed, status, results) =
        parse_compound(c.compound(&[Msg::Tclunk { tag: 32, fid: 1 }]));
    assert_eq!((completed, status), (0, COMPOUND_EINVAL));
    assert!(results.is_empty());

    // Virtual-desktop snapshot change revokes the vdesk lease.
    let table2 = "1 local * 3 - desk1\n";
    registry.set_vdesk_snapshots(table2.into(), map.into());
    let (cb, _) = c.callback();
    let Msg::TleaseRevoke { tag: cb_tag, qid_path, lease_gen, target_mode, num_blocks, block_ranges } = cb else {
        panic!("expected Tlease_revoke, got {cb:?}");
    };
    assert!((0x8000..=0xFFFE).contains(&cb_tag));
    assert_eq!(qid_path, (3u64 << 16) | 17);
    assert_eq!((lease_gen, target_mode, num_blocks), (2, 2, 1));
    assert_eq!(block_ranges, {
        let mut r = 0u32.to_le_bytes().to_vec();
        r.extend_from_slice(&u32::MAX.to_le_bytes());
        r
    });
    c.quiet_callbacks();

    // Rlease_ack is consumed without a reply.
    let ack_tag = c.tag();
    c.send(Msg::RleaseAck { tag: ack_tag, qid_path, lease_gen, client_status: 0 });
    c.quiet_replies();

    // The generation is bumped on later replies too.
    let (r, exts) = c.walk(1, 8, &["wsys", "vdesk"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    assert_eq!(exts.qid_volatility.expect("bumped lease gen").lease_gen, 2);
    c.clunk(8);

    // Setting identical snapshots emits nothing.
    registry.set_vdesk_snapshots(table2.into(), map.into());
    c.quiet_callbacks();

    // Map change revokes only the map lease.
    let map2 = "screen 100 100\nwin 1 1 0 0 50 50 0\n";
    registry.set_vdesk_snapshots(table2.into(), map2.into());
    let (cb, _) = c.callback();
    assert!(matches!(cb, Msg::TleaseRevoke { qid_path, lease_gen: 2, .. }
        if qid_path == ((3u64 << 16) | 18)));
    let ack_tag = c.tag();
    c.send(Msg::RleaseAck { tag: ack_tag, qid_path: (3u64 << 16) | 18, lease_gen: 2, client_status: 0 });
    c.quiet_replies();

    // Window state changes revoke wctl; identical state does nothing.
    shared.set_window_state(Rectangle::from_coords(0, 0, 200, 100), true, false);
    let (cb, _) = c.callback();
    let Msg::TleaseRevoke { qid_path, lease_gen, .. } = cb else {
        panic!("expected wctl revoke, got {cb:?}");
    };
    assert_eq!((qid_path, lease_gen), ((3u64 << 16) | 5, 2));
    let ack_tag = c.tag();
    c.send(Msg::RleaseAck { tag: ack_tag, qid_path, lease_gen, client_status: 0 });
    shared.set_window_state(Rectangle::from_coords(0, 0, 200, 100), true, false);
    c.quiet_callbacks();

    // Label writes revoke the label lease (reply first, callback after).
    let (r, _) = c.write(7, b"hello\n");
    assert!(matches!(r, Msg::Rwrite { count: 6, .. }));
    let (cb, _) = c.callback();
    assert!(matches!(cb, Msg::TleaseRevoke { qid_path, lease_gen: 2, .. }
        if qid_path == ((3u64 << 16) | 9)));

    // Mouse lifecycle also invalidates wctl on the extended client.
    let (r, _) = c.walk(1, 9, &["mouse"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    let (r, _) = c.open(9, 0);
    assert!(matches!(r, Msg::Ropen { .. }));
    let (cb, _) = c.callback();
    assert!(matches!(cb, Msg::TleaseRevoke { qid_path, .. }
        if qid_path == ((3u64 << 16) | 5)));
}

#[test]
fn extended_desktop_event_file_wakes_blocked_readers() {
    let registry = WinDevRegistry::new();
    let shared = window(3, "rc 3");
    registry.insert(Arc::clone(&shared));
    registry.set_vdesk_snapshots("1 local * 1 - desk1\n".into(), "screen 100 100\n".into());
    let mut c = ExtClient::from_registry(registry.clone());

    let (r, _) = c.attach(1, 3);
    assert!(matches!(r, Msg::Rattach { .. }));
    let (r, _) = c.walk(1, 2, &["wsys", "vdeskevent"]);
    assert!(matches!(r, Msg::Rwalk { .. }));
    let (r, _) = c.open(2, 0);
    assert!(matches!(r, Msg::Ropen { .. }));

    let wake_registry = registry.clone();
    let wake = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        wake_registry.set_vdesk_snapshots(
            "1 local * 2 - desk1\n2 local - 0 - desk2\n".into(),
            "screen 100 100\n".into(),
        );
    });
    let (r, _) = c.read(2, 0, 64);
    wake.join().unwrap();
    match r {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8(data).unwrap();
            assert!(text.trim().parse::<u64>().unwrap() >= 1, "{text:?}");
        }
        other => panic!("unexpected event read reply {other:?}"),
    }
}

struct ClassicClient {
    out: io::PipeWriter,
    replies: Receiver<Msg>,
    server: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    tag: u16,
}

impl ClassicClient {
    fn from_shared(shared: Arc<WinDevShared>) -> Self {
        let (mut c_read, s_write) = io::pipe().unwrap();
        let (s_read, mut c_write) = io::pipe().unwrap();
        let server = std::thread::spawn(move || {
            let _ = serve_window_dev(s_read, s_write, shared, |_| {});
        });
        let tversion = Msg::Tversion { tag: 0xffff, msize: 16_384, version: VERSION.to_vec() };
        write_message(&mut c_write, &tversion.to_vec().unwrap()).unwrap();
        c_write.flush().unwrap();
        let raw = read_message(&mut c_read, 16_384).unwrap().expect("classic Rversion");
        let (rversion, took) = Msg::decode(&raw).expect("classic Rversion");
        assert_eq!(took, raw.len());
        assert!(matches!(&rversion, Msg::Rversion { version, .. } if version == VERSION));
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
        Self { out: c_write, replies, server: Some(server), reader: Some(reader), tag: 10 }
    }

    fn call(&mut self, msg: Msg) -> Msg {
        write_message(&mut self.out, &msg.to_vec().unwrap()).unwrap();
        self.out.flush().unwrap();
        self.replies.recv_timeout(WAIT).expect("classic reply")
    }

    fn tag(&mut self) -> u16 {
        self.tag += 1;
        self.tag
    }
}

impl Drop for ClassicClient {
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

#[test]
fn classic_9p2000_offer_falls_back_and_serves_classic_mouse_reads() {
    let shared = window(3, "rc 3");
    let client_shared = Arc::clone(&shared);
    let mut c = ClassicClient::from_shared(shared);
    let r = c.call(Msg::Tattach {
        tag: 1,
        fid: 1,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: vec![],
    });
    assert!(matches!(r, Msg::Rattach { .. }));
    let walk = Msg::Twalk {
        tag: 2,
        fid: 1,
        newfid: 2,
        wname: vec![b"mouse".to_vec()],
    };
    assert!(matches!(c.call(walk), Msg::Rwalk { .. }));
    let open = Msg::Topen { tag: 3, fid: 2, mode: 0 };
    assert!(matches!(c.call(open), Msg::Ropen { .. }));
    let event = mouse(9, 8, 1, 4);
    client_shared.push_mouse(&event);
    let read = Msg::Tread { tag: 4, fid: 2, offset: 0, count: MOUSE_PACKET_LEN as u32 };
    match c.call(read) {
        Msg::Rread { data, .. } => assert_eq_mouse(&data, event),
        other => panic!("unexpected {other:?}"),
    }

    // Extended-only messages stay refused on a plain 9P2000 session.
    let compound = Msg::Tcompound {
        tag: c.tag(),
        num_ops: 1,
        op_stream: Msg::Tstat { tag: 9, fid: 1 }.to_vec().unwrap(),
    };
    assert!(matches!(c.call(compound), Msg::Rerror { .. }));
    let stream = Msg::Tstream {
        tag: c.tag(),
        fid_handle: handle(2),
        stream_id: 1,
        offset: 0,
        count: 0,
        flags: STREAM_OPEN_READ,
        data: vec![],
    };
    assert!(matches!(c.call(stream), Msg::Rerror { .. }));
}

fn assert_eq_mouse(data: &[u8], event: MouseEvent) {
    assert_eq!(parse_mouse_packet(data).unwrap(), event);
}
