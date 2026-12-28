//! Host tests for the extended 9P2000.aead-local dialect on `ChatServer`.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::thread;
use std::time::Duration;

use chat_rs::{ChatServer, Principal};
use crypto::identity::Uid;
use r9_9p::{
    COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, NOTAG, OREAD, STREAM_CREDIT, STREAM_DATA,
    STREAM_FIN, STREAM_OPEN_READ, VERSION, VERSION_EXTENDED, decode_ext_msg, encode_ext_msg,
    serve,
};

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

fn extended(msg: &Msg, exts: &Exts) -> Vec<u8> {
    encode_ext_msg(msg, exts).expect("extended message encodes")
}

fn attach(tag: u16, fid: u32, uname: &str) -> Msg {
    Msg::Tattach {
        tag,
        fid,
        afid: NOFID,
        uname: uname.as_bytes().to_vec(),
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

fn compound(tag: u16, ops: &[Msg]) -> Msg {
    let mut op_stream = Vec::new();
    for op in ops {
        op_stream.extend_from_slice(&classic(op));
    }
    Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream }
}

fn decode_classic_replies(outbox: &[u8]) -> Vec<Msg> {
    let mut replies = Vec::new();
    let mut rest = outbox;
    while !rest.is_empty() {
        let (msg, took) = Msg::decode(rest).expect("classic reply decodes");
        replies.push(msg);
        rest = &rest[took..];
    }
    replies
}

fn decode_extended_replies(outbox: &[u8], first_is_classic: bool) -> Vec<(Msg, Exts)> {
    let mut replies = Vec::new();
    let mut rest = outbox;
    let mut first = true;
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let frame = &rest[..size];
        if first && first_is_classic {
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

fn run_extended(
    server: &mut ChatServer,
    requests: Vec<u8>,
    first_reply_classic: bool,
) -> Vec<(Msg, Exts)> {
    let mut conn = Duplex { inbox: requests, ..Duplex::default() };
    serve(&mut conn, server).expect("extended conversation completes");
    decode_extended_replies(&conn.outbox, first_reply_classic)
}

fn credit(exts: &Exts) -> u32 {
    exts.stream_prio.expect("stream priority TLV") & 0x3fff_ffff
}

fn volatility_class(exts: &Exts) -> u8 {
    exts.qid_volatility.expect("qid volatility TLV").class
}

#[test]
fn extended_tversion_marks_live_log_stream_and_serves_tstream() {
    let server = ChatServer::seeded();
    server.append(Principal::native(Uid::new(1001).unwrap()), "lobby", "hello world").unwrap();
    let expected: Vec<u8> = server
        .transcript(Principal::native(Uid::new(1001).unwrap()), "lobby")
        .unwrap()
        .iter()
        .flat_map(|message| message.encode().into_bytes())
        .collect();

    let mut requests = Vec::new();
    requests.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    }));
    requests.extend_from_slice(&extended(&attach(1, 1, "larry"), &Exts::default()));
    requests.extend_from_slice(&extended(
        &walk(2, 1, 2, &["lobby"]),
        &Exts::default(),
    ));
    requests.extend_from_slice(&extended(
        &walk(3, 1, 3, &["lobby", "log"]),
        &Exts::default(),
    ));
    requests.extend_from_slice(&extended(
        &Msg::Topen { tag: 4, fid: 3, mode: OREAD },
        &Exts::default(),
    ));
    requests.extend_from_slice(&extended(
        &Msg::Topen { tag: 5, fid: 2, mode: OREAD },
        &Exts::default(),
    ));

    let mut server = server;
    let replies = {
        let mut input = requests;
        input.extend_from_slice(&extended(
            &stream_msg(10, 3, 7, 0, 0, STREAM_OPEN_READ),
            &Exts::default(),
        ));
        input.extend_from_slice(&extended(
            &stream_msg(11, 3, 7, 0, 8, STREAM_OPEN_READ | STREAM_DATA),
            &Exts::default(),
        ));
        let rest_offset = 8u64;
        input.extend_from_slice(&extended(
            &stream_msg(12, 3, 7, rest_offset, 4096, STREAM_DATA),
            &Exts::default(),
        ));
        // A read at the end without a deadline is an immediate empty EOF probe.
        input.extend_from_slice(&extended(
            &stream_msg(13, 3, 7, expected.len() as u64, 16, STREAM_DATA),
            &Exts::default(),
        ));
        input.extend_from_slice(&extended(
            &stream_msg(14, 3, 7, 0, 0, STREAM_CREDIT),
            &Exts::default(),
        ));
        input.extend_from_slice(&extended(
            &stream_msg(15, 3, 7, 0, 0, STREAM_FIN),
            &Exts::default(),
        ));
        input.extend_from_slice(&extended(
            &stream_msg(16, 3, 7, 0, 16, STREAM_DATA),
            &Exts::default(),
        ));
        // Classic Tread fallback against the same live transcript.
        input.extend_from_slice(&extended(
            &Msg::Tread { tag: 17, fid: 3, offset: 0, count: 4096 },
            &Exts::default(),
        ));
        run_extended(&mut server, input, true)
    };

    let (version, _) = &replies[0];
    assert!(matches!(
        version,
        Msg::Rversion { version, .. } if version == VERSION_EXTENDED
    ));
    let (_, attach_exts) = &replies[1];
    assert_eq!(volatility_class(attach_exts), 0x80);
    assert!(attach_exts.stream_prio.is_none());

    let (_, room_exts) = &replies[2];
    assert_eq!(volatility_class(room_exts), 0x80);
    assert!(room_exts.stream_prio.is_none());

    let (_, log_walk_exts) = &replies[3];
    assert_eq!(volatility_class(log_walk_exts), 0x80);
    assert!(log_walk_exts.stream_prio.is_some());

    let (open_reply, open_exts) = &replies[4];
    assert!(matches!(open_reply, Msg::Ropen { .. }));
    assert_eq!(volatility_class(open_exts), 0x80);
    assert!(open_exts.stream_prio.is_some());
    assert_eq!(open_exts.qid_volatility.unwrap().granted_mode, 1);

    let (dir_open, dir_exts) = &replies[5];
    assert!(matches!(dir_open, Msg::Ropen { .. }));
    assert_eq!(volatility_class(dir_exts), 0x80);
    assert!(dir_exts.stream_prio.is_none());

    let (stream_open, stream_open_exts) = &replies[6];
    match stream_open {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!((*stream_id, *chunk_seq), (7, 0));
            assert!(data.is_empty());
        }
        other => panic!("expected Rstream open, got {other:?}"),
    }
    assert_eq!(credit(stream_open_exts), 64 * 1024);
    assert_eq!(volatility_class(stream_open_exts), 0x80);

    let (first_chunk, first_exts) = &replies[7];
    match first_chunk {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!(*stream_id, 7);
            assert_eq!(*chunk_seq, 8);
            assert_eq!(data, &expected[..8]);
        }
        other => panic!("expected Rstream data, got {other:?}"),
    }
    assert_eq!(credit(first_exts), 64 * 1024 - 8);
    assert_eq!(volatility_class(first_exts), 0x80);

    let (rest, rest_exts) = &replies[8];
    match rest {
        Msg::Rstream { data, .. } => assert_eq!(data, &expected[8..]),
        other => panic!("expected Rstream tail, got {other:?}"),
    }
    assert_eq!(credit(rest_exts), 64 * 1024 - expected.len() as u32);

    let (eof, _) = &replies[9];
    assert!(matches!(eof, Msg::Rstream { data, .. } if data.is_empty()));

    let (credit_reply, credit_exts) = &replies[10];
    assert!(matches!(credit_reply, Msg::Rstream { data, .. } if data.is_empty()));
    assert_eq!(credit(credit_exts), 64 * 1024);

    let (fin, _) = &replies[11];
    assert!(matches!(fin, Msg::Rstream { data, .. } if data.is_empty()));

    let (after_fin, _) = &replies[12];
    assert!(matches!(after_fin, Msg::Rerror { ename, .. } if ename == b"stream is not open"));

    let (fallback, _) = &replies[13];
    match fallback {
        Msg::Rread { data, .. } => assert_eq!(data, &expected),
        other => panic!("expected classic Rread fallback, got {other:?}"),
    }

}

#[test]
fn extended_compound_reads_room_listing_and_metadata() {
    let server = ChatServer::seeded();
    server.append(Principal::native(Uid::new(1001).unwrap()), "lobby", "compound message").unwrap();
    let mut server = server;
    let mut input = Vec::new();
    input.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    }));
    input.extend_from_slice(&extended(&attach(1, 1, "larry"), &Exts::default()));

    let ops = [
        walk(21, 1, FID_CURRENT, &["lobby"]),
        Msg::Tstat { tag: 22, fid: FID_CURRENT },
        Msg::Topen { tag: 23, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 24, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 25, fid: FID_CURRENT },
    ];
    input.extend_from_slice(&extended(&compound(20, &ops), &Exts::default()));

    let ops = [
        walk(31, 1, FID_CURRENT, &["lobby", "ctl"]),
        Msg::Tstat { tag: 32, fid: FID_CURRENT },
        Msg::Topen { tag: 33, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 34, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 35, fid: FID_CURRENT },
    ];
    input.extend_from_slice(&extended(&compound(30, &ops), &Exts::default()));

    let ops = [
        walk(41, 1, FID_CURRENT, &["lobby", "members"]),
        Msg::Tstat { tag: 42, fid: FID_CURRENT },
        Msg::Topen { tag: 43, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 44, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 45, fid: FID_CURRENT },
    ];
    input.extend_from_slice(&extended(&compound(40, &ops), &Exts::default()));

    let replies = run_extended(&mut server, input, true);
    assert_eq!(replies.len(), 5);
    assert_eq!(replies[0].1.stream_prio, None);

    let results1 = compound_results(&replies[2].0);
    assert_eq!(results1.len(), 5);
    match &results1[1] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = r9_9p::Stat::decode(stat).expect("room stat decodes");
            assert_eq!(record.name, b"lobby");
            assert!(record.qid.is_dir());
        }
        other => panic!("expected Rstat, got {other:?}"),
    }
    match &results1[3] {
        Msg::Rread { data, .. } => {
            assert!(!data.is_empty());
            assert!(data.windows(3).any(|window| window == b"log"));
        }
        other => panic!("expected Rread, got {other:?}"),
    }

    let results2 = compound_results(&replies[3].0);
    match &results2[3] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("room lobby"), "{text}");
            assert!(text.contains("mode public"), "{text}");
            assert!(text.contains("posts 1"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }

    let results3 = compound_results(&replies[4].0);
    match &results3[3] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("uid 1001 larry both"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn compound_results(reply: &Msg) -> Vec<Msg> {
    match reply {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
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
        other => panic!("expected Rcompound, got {other:?}"),
    }
}

#[test]
fn extended_stream_blocks_until_a_new_message_arrives() {
    let server = ChatServer::seeded();
    let writer = server.clone();
    let appender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        writer
            .append(Principal::native(Uid::new(1001).unwrap()), "lobby", "live update")
            .expect("append succeeds");
    });

    let mut input = Vec::new();
    input.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    }));
    input.extend_from_slice(&extended(&attach(1, 1, "larry"), &Exts::default()));
    input.extend_from_slice(&extended(
        &walk(2, 1, 2, &["lobby", "log"]),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Topen { tag: 3, fid: 2, mode: OREAD },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(4, 2, 11, 0, 0, STREAM_OPEN_READ),
        &Exts::default(),
    ));
    let deadline = Exts { deadline: Some(2_000_000_000), ..Exts::default() };
    input.extend_from_slice(&extended(
        &stream_msg(5, 2, 11, 0, 1024, STREAM_DATA),
        &deadline,
    ));

    let mut server = server;
    let replies = run_extended(&mut server, input, true);
    appender.join().unwrap();
    match &replies[5].0 {
        Msg::Rstream { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("live update"), "{text}");
            assert!(text.ends_with('\n'), "{text}");
        }
        other => panic!("expected blocked Rstream data, got {other:?}"),
    }
}

#[test]
fn classic_conversation_read_fallback_is_unchanged() {
    let mut server = ChatServer::seeded();
    server.append(Principal::native(Uid::new(1001).unwrap()), "lobby", "classic").unwrap();
    let mut input = Vec::new();
    input.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION.to_vec(),
    }));
    input.extend_from_slice(&classic(&attach(1, 1, "larry")));
    input.extend_from_slice(&classic(&walk(2, 1, 2, &["lobby", "log"])));
    input.extend_from_slice(&classic(&Msg::Topen { tag: 3, fid: 2, mode: OREAD }));
    input.extend_from_slice(&classic(&Msg::Tread { tag: 4, fid: 2, offset: 0, count: 4096 }));
    input.extend_from_slice(&classic(&Msg::Tread {
        tag: 5,
        fid: 2,
        offset: 4096,
        count: 4096,
    }));
    let mut conn = Duplex { inbox: input, ..Duplex::default() };
    serve(&mut conn, &mut server).expect("classic conversation completes");
    let replies = decode_classic_replies(&conn.outbox);
    assert!(matches!(
        &replies[0],
        Msg::Rversion { version, .. } if version == VERSION
    ));
    match &replies[4] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("classic"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }
    assert!(matches!(&replies[5], Msg::Rread { data, .. } if data.is_empty()));
}
