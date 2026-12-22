//! Host tests for the extended 9P2000.aead-local dialect on `/mnt/acme`.

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use acme::AcmeFs;
use acme::srv::spawn_server;
use r9_9p::{
    COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, NOTAG, OREAD, ORDWR, STREAM_DATA, STREAM_FIN,
    STREAM_OPEN_READ, VERSION_EXTENDED, VolatilityClass, decode_ext_msg, encode_ext_msg,
    read_message, serve, write_message,
};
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

fn classic(msg: &Msg) -> Vec<u8> {
    msg.to_vec().expect("classic message encodes")
}

fn extended(msg: &Msg) -> Vec<u8> {
    encode_ext_msg(msg, &Exts::default()).expect("extended message encodes")
}

fn attach(tag: u16, fid: u32) -> Msg {
    Msg::Tattach {
        tag,
        fid,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: Vec::new(),
    }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn compound(tag: u16, ops: &[Msg]) -> Msg {
    let mut op_stream = Vec::new();
    for op in ops {
        op_stream.extend_from_slice(&classic(op));
    }
    Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream }
}

fn stream_msg(
    tag: u16,
    fid: u32,
    stream_id: u32,
    offset: u64,
    count: u32,
    flags: u16,
) -> Msg {
    Msg::Tstream {
        tag,
        fid_handle: (fid as u64).to_le_bytes(),
        stream_id,
        offset,
        count,
        flags,
        data: Vec::new(),
    }
}

fn decode_extended_replies(outbox: &[u8]) -> Vec<(Msg, Exts)> {
    let mut replies = Vec::new();
    let mut rest = outbox;
    let mut first = true;
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let frame = &rest[..size];
        if first {
            let (msg, took) = Msg::decode(frame).expect("classic version reply decodes");
            assert_eq!(took, size);
            replies.push((msg, Exts::default()));
        } else {
            let (msg, ext) = decode_ext_msg(frame).expect("extended reply decodes");
            replies.push((msg, ext.exts));
        }
        first = false;
        rest = &rest[size..];
    }
    replies
}

fn compound_results(reply: &Msg) -> Vec<Msg> {
    let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
        panic!("expected Rcompound, got {reply:?}");
    };
    assert_eq!(*status, COMPOUND_OK);
    let mut results = Vec::new();
    let mut rest = result_stream.as_slice();
    while !rest.is_empty() {
        let (msg, took) = Msg::decode(rest).expect("compound result decodes");
        results.push(msg);
        rest = &rest[took..];
    }
    assert_eq!(results.len() as u16, *num_completed);
    results
}

fn ext_class(exts: &Exts) -> VolatilityClass {
    exts.qid_volatility.expect("qid volatility TLV").class().expect("valid class")
}

#[test]
fn extended_conversation_reports_volatility_stream_marks_and_compounds() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 1000, 700));
    let _ = fs.alloc_window("/tmp/hello", "hello\n", None);
    let mut input = Vec::new();
    input.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    }));
    input.extend_from_slice(&extended(&attach(1, 1)));

    let expected = [("ctl", OREAD), ("tag", OREAD), ("body", ORDWR)];
    for (i, (name, mode)) in expected.iter().enumerate() {
        let fid = 2 + i as u32;
        input.extend_from_slice(&extended(&walk(2, 1, fid, &["1", name])));
        input.extend_from_slice(&extended(&Msg::Topen { tag: 3, fid, mode: *mode }));
    }
    input.extend_from_slice(&extended(&walk(4, 1, 5, &["1"])));
    input.extend_from_slice(&extended(&Msg::Topen { tag: 5, fid: 5, mode: OREAD }));
    input.extend_from_slice(&extended(&walk(6, 1, 6, &["1", "event"])));
    input.extend_from_slice(&extended(&Msg::Topen { tag: 7, fid: 6, mode: OREAD }));
    input.extend_from_slice(&extended(&walk(8, 1, 7, &["log"])));
    input.extend_from_slice(&extended(&Msg::Topen { tag: 9, fid: 7, mode: OREAD }));
    input.extend_from_slice(&extended(&walk(10, 1, 8, &["1", "errors"])));
    input.extend_from_slice(&extended(&Msg::Topen { tag: 11, fid: 8, mode: OREAD }));

    let ctl_ops = [
        walk(21, 1, FID_CURRENT, &["1", "ctl"]),
        Msg::Tstat { tag: 22, fid: FID_CURRENT },
        Msg::Topen { tag: 23, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 24, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 25, fid: FID_CURRENT },
    ];
    let tag_ops = [
        walk(31, 1, FID_CURRENT, &["1", "tag"]),
        Msg::Topen { tag: 32, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 33, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 34, fid: FID_CURRENT },
    ];
    let body_ops = [
        walk(41, 1, FID_CURRENT, &["1", "body"]),
        Msg::Topen { tag: 42, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 43, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 44, fid: FID_CURRENT },
    ];
    let index_ops = [
        walk(51, 1, FID_CURRENT, &["index"]),
        Msg::Topen { tag: 52, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 53, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 54, fid: FID_CURRENT },
    ];
    input.extend_from_slice(&extended(&compound(60, &ctl_ops)));
    input.extend_from_slice(&extended(&compound(61, &tag_ops)));
    input.extend_from_slice(&extended(&compound(62, &body_ops)));
    input.extend_from_slice(&extended(&compound(63, &index_ops)));

    let mut conn = Duplex { inbox: input, ..Duplex::default() };
    serve(&mut conn, &mut fs).expect("the conversation ends cleanly");
    let replies = decode_extended_replies(&conn.outbox);
    assert!(matches!(
        &replies[0].0,
        Msg::Rversion { version, .. } if version == VERSION_EXTENDED
    ));
    assert_eq!(ext_class(&replies[1].1), VolatilityClass::Leased, "root directory");
    let mut idx = 2;
    for (name, mode) in &expected {
        assert_eq_class_and_mark(&replies[idx], VolatilityClass::Leased, false, name);
        assert_eq!(
            replies[idx + 1].1.qid_volatility.unwrap().granted_mode,
            if *mode == OREAD { 1 } else { 2 }
        );
        assert_eq!(ext_class(&replies[idx + 1].1), VolatilityClass::Leased);
        assert!(replies[idx + 1].1.stream_prio.is_none());
        idx += 2;
    }
    // Window directory.
    assert_eq!(ext_class(&replies[idx].1), VolatilityClass::Leased);
    assert_eq!(ext_class(&replies[idx + 1].1), VolatilityClass::Leased);
    assert!(replies[idx + 1].1.stream_prio.is_none());
    idx += 2;
    // event: volatile and stream-marked on walk and open.
    assert_eq!(ext_class(&replies[idx].1), VolatilityClass::Volatile);
    assert!(replies[idx].1.stream_prio.is_some());
    assert_eq!(ext_class(&replies[idx + 1].1), VolatilityClass::Volatile);
    assert!(replies[idx + 1].1.stream_prio.is_some());
    idx += 2;
    // log: volatile and stream-marked.
    assert_eq!(ext_class(&replies[idx].1), VolatilityClass::Volatile);
    assert!(replies[idx].1.stream_prio.is_some());
    assert_eq!(ext_class(&replies[idx + 1].1), VolatilityClass::Volatile);
    assert!(replies[idx + 1].1.stream_prio.is_some());
    idx += 2;
    // errors: volatile, not stream-marked.
    assert_eq!(ext_class(&replies[idx].1), VolatilityClass::Volatile);
    assert!(replies[idx].1.stream_prio.is_none());
    assert_eq!(ext_class(&replies[idx + 1].1), VolatilityClass::Volatile);
    assert!(replies[idx + 1].1.stream_prio.is_none());
    idx += 2;

    let ctl = compound_results(&replies[idx].0);
    match &ctl[1] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = r9_9p::Stat::decode(stat).expect("ctl stat");
            assert_eq!(record.name, b"ctl");
        }
        other => panic!("expected Rstat, got {other:?}"),
    }
    match &ctl[3] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.starts_with("          1"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }
    let tag = compound_results(&replies[idx + 1].0);
    match &tag[2] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("Del Snarf"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }
    let body = compound_results(&replies[idx + 2].0);
    match &body[2] {
        Msg::Rread { data, .. } => assert_eq!(data, b"hello\n"),
        other => panic!("expected Rread, got {other:?}"),
    }
    let index = compound_results(&replies[idx + 3].0);
    match &index[2] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("/tmp/hello"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn assert_eq_class_and_mark(
    reply: &(Msg, Exts),
    class: VolatilityClass,
    marked: bool,
    name: &str,
) {
    assert!(matches!(reply.0, Msg::Rwalk { .. }), "{name}: {:?}", reply.0);
    assert_eq!(ext_class(&reply.1), class, "{name}");
    assert_eq!(reply.1.stream_prio.is_some(), marked, "{name}");
}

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

fn send_ext(client: &mut End, msg: &Msg) {
    let bytes = encode_ext_msg(msg, &Exts::default()).expect("extended request");
    write_message(&mut client.tx, &bytes).unwrap();
}

fn recv_ext(client: &mut End) -> (Msg, Exts) {
    let bytes = read_message(&mut client.rx, 1 << 20).unwrap().expect("a reply");
    let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let (msg, frame) = decode_ext_msg(&bytes[..size]).expect("extended reply");
    (msg, frame.exts.clone())
}

fn rpc_ext(client: &mut End, msg: Msg) -> (Msg, Exts) {
    send_ext(client, &msg);
    recv_ext(client)
}

#[test]
fn srv_extended_tversion_and_blocking_event_tstream() {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 800, 600));
    let id = fs.alloc_window("", "echo hi\n", None);
    let fs = Arc::new(Mutex::new(fs));
    let (server_end, mut client) = duplex();
    let server = spawn_server(fs.clone(), server_end.rx, server_end.tx, Box::new(|| {})).unwrap();

    let version = Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    };
    write_message(&mut client.tx, &classic(&version)).unwrap();
    let bytes = read_message(&mut client.rx, 1 << 20).unwrap().expect("a reply");
    let (reply, _) = Msg::decode(&bytes).expect("classic Rversion");
    assert!(matches!(&reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED));

    let (reply, _) = rpc_ext(&mut client, attach(1, 1));
    assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
    let (reply, exts) = rpc_ext(&mut client, walk(2, 1, 2, &["1", "event"]));
    assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
    assert_eq!(ext_class(&exts), VolatilityClass::Volatile);
    assert!(exts.stream_prio.is_some());
    let (reply, exts) = rpc_ext(&mut client, Msg::Topen { tag: 3, fid: 2, mode: OREAD });
    assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
    assert_eq!(ext_class(&exts), VolatilityClass::Volatile);
    assert!(exts.stream_prio.is_some());

    let (reply, exts) = rpc_ext(&mut client, stream_msg(4, 2, 9, 0, 0, STREAM_OPEN_READ));
    assert!(matches!(reply, Msg::Rstream { stream_id: 9, data, .. } if data.is_empty()));
    let (tier, credit) = r9_9p::tlv::stream_prio_parts(exts.stream_prio.expect("stream credit"));
    assert_eq!(tier, 2);
    assert_eq!(credit, 64 * 1024);
    assert_eq!(ext_class(&exts), VolatilityClass::Volatile);

    send_ext(&mut client, &stream_msg(5, 2, 9, 0, 8192, STREAM_OPEN_READ | STREAM_DATA));
    thread::sleep(Duration::from_millis(30));
    fs.lock().unwrap().emit_event(id, 'F', 'I', 0, 5, 0, "hello");
    let (reply, _) = recv_ext(&mut client);
    match reply {
        Msg::Rstream { tag, stream_id, data, .. } => {
            assert_eq!((tag, stream_id), (5, 9));
            assert_eq!(data, b"FI0 5 0 5 hello\n");
        }
        other => panic!("expected blocked event Rstream, got {other:?}"),
    }
    let (reply, _) = rpc_ext(&mut client, stream_msg(6, 2, 9, 0, 0, STREAM_FIN));
    assert!(matches!(reply, Msg::Rstream { stream_id: 9, .. }));

    drop(client);
    server.join().unwrap().unwrap();
}
