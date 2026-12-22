//! The plumber's file server over a pipe pair, driven by an r9-9p client:
//! a send reaching two readers of a port, a reader taking a message in
//! pieces, held messages for `plumb client`, `plumb start`, the rules file
//! rewritten, flushes and the donor's refusals.

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::{Fsys, Rules};
use r9_9p::{
    COMPOUND_ENOENT, COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, Qid, Stat, STREAM_CREDIT,
    STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, VERSION_EXTENDED, VolatilityClass, decode_ext_msg,
    encode_ext_msg, read_message, write_message,
};
use r9_plumb::{Plumbattr, Plumbmsg, pack, unpack};

struct Duplex {
    rx: PipeReader,
    tx: PipeWriter,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.rx.read(buf)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tx.flush()
    }
}

type Started = Arc<Mutex<Vec<Vec<String>>>>;

struct Client {
    conn: Duplex,
    started: Started,
    server: Option<thread::JoinHandle<io::Result<()>>>,
}

const RULES: &str = "plumb to seemail\n\n\
type is text\n\
data matches '[a-z]+\\.c'\n\
plumb to edit\n\n\
type is text\n\
data matches 'run (.*)'\n\
plumb to none\n\
plumb start rc -c $1\n\n\
type is text\n\
data matches 'img:(.*)'\n\
plumb to image\n\
plumb client page $1\n";

impl Client {
    fn new(rules: &str) -> Client {
        let mut c = Client::new_version(rules, b"9P2000");
        let r = c.rpc(Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        });
        assert!(matches!(r, Msg::Rattach { .. }), "{r:?}");
        c
    }

    fn new_version(rules: &str, version: &[u8]) -> Client {
        let mut r = Rules::new();
        r.readrules("test", rules.as_bytes().to_vec()).unwrap();
        let started: Started = Arc::default();
        let record = started.clone();
        let starter = move |argv: Vec<Vec<u8>>| {
            let argv = argv.iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect();
            record.lock().unwrap().push(argv);
        };
        let mut fsys = Fsys::new(r, "glenda", Box::new(starter));
        let (srx, ctx) = io::pipe().unwrap();
        let (crx, stx) = io::pipe().unwrap();
        let server = thread::spawn(move || {
            let mut conn = Duplex { rx: srx, tx: stx };
            crate::serve(&mut conn, &mut fsys)
        });
        let mut c = Client { conn: Duplex { rx: crx, tx: ctx }, started, server: Some(server) };
        let r = c.rpc(Msg::Tversion { tag: 0xffff, msize: 8192 + 24, version: version.to_vec() });
        match r {
            Msg::Rversion { version: got, .. } if version == VERSION_EXTENDED => {
                assert_eq!(got, VERSION_EXTENDED)
            }
            Msg::Rversion { version: got, .. } => assert_eq!(got, b"9P2000".to_vec()),
            other => panic!("version: {other:?}"),
        }
        c
    }

    fn new_extended(rules: &str) -> Client {
        Client::new_version(rules, VERSION_EXTENDED)
    }

    fn attach_ext(&mut self, fid: u32) -> (Msg, Exts) {
        self.rpc_ext(Msg::Tattach {
            tag: 1,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        })
    }

    fn send(&mut self, m: Msg) {
        write_message(&mut self.conn, &m.to_vec().unwrap()).unwrap();
    }

    fn recv(&mut self) -> Msg {
        let bytes = read_message(&mut self.conn, 65536).unwrap().expect("a reply");
        Msg::decode(&bytes).unwrap().0
    }

    fn rpc(&mut self, m: Msg) -> Msg {
        self.send(m);
        self.recv()
    }

    fn send_ext(&mut self, m: &Msg) {
        let bytes = encode_ext_msg(m, &Exts::default()).expect("extended request");
        write_message(&mut self.conn, &bytes).unwrap();
    }

    fn recv_ext(&mut self) -> (Msg, Exts) {
        let bytes = read_message(&mut self.conn, 65536).unwrap().expect("a reply");
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let (msg, frame) = decode_ext_msg(&bytes[..size]).expect("extended reply");
        (msg, frame.exts.clone())
    }

    fn rpc_ext(&mut self, m: Msg) -> (Msg, Exts) {
        self.send_ext(&m);
        self.recv_ext()
    }

    fn walk_ext(&mut self, fid: u32, from: u32, name: &str) -> (Msg, Exts) {
        self.rpc_ext(Msg::Twalk {
            tag: 2,
            fid: from,
            newfid: fid,
            wname: vec![name.as_bytes().to_vec()],
        })
    }

    fn open_ext(&mut self, fid: u32, from: u32, name: &str, mode: u8) -> (Msg, Exts) {
        let (r, _) = self.walk_ext(fid, from, name);
        assert!(matches!(r, Msg::Rwalk { .. }), "walk {name}: {r:?}");
        self.rpc_ext(Msg::Topen { tag: 3, fid, mode })
    }

    fn walk(&mut self, fid: u32, name: &str) -> Msg {
        self.rpc(Msg::Twalk { tag: 2, fid: 0, newfid: fid, wname: vec![name.as_bytes().to_vec()] })
    }

    fn open(&mut self, fid: u32, name: &str, mode: u8) -> Msg {
        let r = self.walk(fid, name);
        assert!(matches!(r, Msg::Rwalk { .. }), "walk {name}: {r:?}");
        self.rpc(Msg::Topen { tag: 3, fid, mode })
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> Msg {
        self.rpc(Msg::Twrite { tag: 4, fid, offset: 0, data: data.to_vec() })
    }

    fn plumb(&mut self, fid: u32, m: &Plumbmsg) -> Msg {
        self.write(fid, &pack(m))
    }

    fn read_all(&mut self, fid: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let r = self.rpc(Msg::Tread { tag: 5, fid, offset: out.len() as i64, count: 8192 });
            let Msg::Rread { data, .. } = r else { panic!("{r:?}") };
            if data.is_empty() {
                return out;
            }
            out.extend_from_slice(&data);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let (_, tx) = io::pipe().unwrap();
        self.conn.tx = tx;
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn ename(m: &Msg) -> String {
    match m {
        Msg::Rerror { ename, .. } => String::from_utf8_lossy(ename).into_owned(),
        other => panic!("not an error: {other:?}"),
    }
}

fn text(data: &str) -> Plumbmsg {
    Plumbmsg::text("test", "", "/usr/glenda", data.as_bytes())
}

#[test]
fn a_send_reaches_every_reader_of_the_port_once() {
    let mut c = Client::new(RULES);
    assert!(matches!(c.open(1, "send", 1), Msg::Ropen { .. }));
    assert!(matches!(c.open(2, "edit", 0), Msg::Ropen { .. }));
    assert!(matches!(c.open(3, "edit", 0), Msg::Ropen { .. }));
    c.send(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 8192 });
    c.send(Msg::Tread { tag: 30, fid: 3, offset: 0, count: 8192 });
    c.send(Msg::Twrite { tag: 40, fid: 1, offset: 0, data: pack(&text("main.c")) });
    let mut want = text("main.c");
    want.dst = b"edit".to_vec();
    // The newest opener is answered first, then the write.
    for tag in [30, 20] {
        match c.recv() {
            Msg::Rread { tag: t, data } => {
                assert_eq!(t, tag);
                assert_eq!(unpack(&data), Some(want.clone()));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(
        matches!(c.recv(), Msg::Rwrite { tag: 40, count } if count as usize == pack(&text("main.c")).len())
    );
}

#[test]
fn a_short_read_takes_the_message_in_pieces() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    c.open(2, "edit", 0);
    c.send(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 10 });
    c.send(Msg::Twrite { tag: 40, fid: 1, offset: 0, data: pack(&text("main.c")) });
    let Msg::Rread { data: first, .. } = c.recv() else { panic!() };
    assert_eq!(first.len(), 10);
    assert!(matches!(c.recv(), Msg::Rwrite { .. }));
    let Msg::Rread { data: rest, .. } =
        c.rpc(Msg::Tread { tag: 21, fid: 2, offset: 0, count: 8192 })
    else {
        panic!()
    };
    let mut want = text("main.c");
    want.dst = b"edit".to_vec();
    assert_eq!(unpack(&[first, rest].concat()), Some(want));
}

#[test]
fn a_message_written_in_two_writes_is_assembled() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    c.open(2, "edit", 0);
    let packed = pack(&text("split.c"));
    let (a, b) = packed.split_at(packed.len() - 3);
    assert!(matches!(c.write(1, a), Msg::Rwrite { .. }));
    c.send(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 8192 });
    assert!(matches!(c.write(1, b), Msg::Rread { .. }));
    assert!(matches!(c.recv(), Msg::Rwrite { .. }));
    assert_eq!(ename(&c.write(1, b"not\na\nmessage")), "bad plumb message format");
}

#[test]
fn start_runs_and_client_holds_until_the_port_opens() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    assert!(matches!(c.plumb(1, &text("run echo hi")), Msg::Rwrite { .. }));
    assert!(matches!(c.plumb(1, &text("img:cat.png")), Msg::Rwrite { .. }));
    assert_eq!(
        *c.started.lock().unwrap(),
        [
            vec!["rc".to_string(), "-c".into(), "echo hi".into()],
            vec!["page".into(), "cat.png".into()]
        ]
    );
    c.open(2, "image", 0);
    let Msg::Rread { data, .. } = c.rpc(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 8192 })
    else {
        panic!()
    };
    assert_eq!(unpack(&data).unwrap().data, b"img:cat.png");
}

#[test]
fn messages_nothing_takes_are_refused_in_the_donors_words() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    assert_eq!(ename(&c.plumb(1, &text("NOTHING"))), "couldn't find destination for message");
    let mut m = text("x");
    m.dst = b"seemail".to_vec();
    assert_eq!(ename(&c.plumb(1, &m)), "no start action for plumb message");
    m.dst = b"nowhere".to_vec();
    assert!(matches!(c.plumb(1, &m), Msg::Rwrite { .. }));
}

#[test]
fn the_rules_file_reads_back_and_is_replaced_by_a_write() {
    let mut c = Client::new(RULES);
    assert!(matches!(c.open(1, "rules", 0), Msg::Ropen { .. }));
    let dump = String::from_utf8(c.read_all(1)).unwrap();
    assert!(
        dump.starts_with("plumb to seemail\nplumb to edit\nplumb to none\nplumb to image\n\n"),
        "{dump}"
    );
    assert!(dump.contains("data\tmatches\t'[a-z]+\\.c'\nplumb\tto\tedit\n\n"));

    assert!(matches!(c.open(2, "rules", 1 | 16), Msg::Ropen { .. }));
    assert_eq!(ename(&c.open(3, "rules", 1)), "file already open");
    assert!(matches!(c.write(2, b"type is text\nplumb to web\n\n"), Msg::Rwrite { .. }));
    assert_eq!(ename(&c.write(2, b"type frob x\n\n")), "unknown verb frob");
    assert!(matches!(c.rpc(Msg::Tclunk { tag: 6, fid: 2 }), Msg::Rclunk { .. }));
    let r = c.rpc(Msg::Tclunk { tag: 6, fid: 1 });
    assert!(matches!(r, Msg::Rclunk { .. }));
    c.open(1, "rules", 0);
    let dump = String::from_utf8(c.read_all(1)).unwrap();
    assert!(dump.ends_with("plumb to web\n\ntype\tis\ttext\nplumb\tto\tweb\n\n"), "{dump}");
    // The old rule sets are gone; their ports stay.
    c.open(4, "send", 1);
    assert_eq!(ename(&c.plumb(4, &text("main.c"))), "no start action for plumb message");
    assert!(matches!(c.walk(5, "edit"), Msg::Rwalk { .. }));
}

#[test]
fn a_flushed_read_is_never_answered() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    c.open(2, "edit", 0);
    c.send(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 8192 });
    assert!(matches!(c.rpc(Msg::Tflush { tag: 21, oldtag: 20 }), Msg::Rflush { tag: 21 }));
    c.send(Msg::Twrite { tag: 40, fid: 1, offset: 0, data: pack(&text("a.c")) });
    assert!(matches!(c.recv(), Msg::Rwrite { tag: 40, .. }));
    let Msg::Rread { tag, data } = c.rpc(Msg::Tread { tag: 22, fid: 2, offset: 0, count: 8192 })
    else {
        panic!()
    };
    assert_eq!((tag, unpack(&data).unwrap().data), (22, b"a.c".to_vec()));
}

#[test]
fn the_directory_lists_rules_send_and_the_ports() {
    let mut c = Client::new(RULES);
    assert!(matches!(c.rpc(Msg::Topen { tag: 3, fid: 0, mode: 0 }), Msg::Ropen { .. }));
    let mut bytes = &c.read_all(0)[..];
    let mut names = Vec::new();
    while let Some((stat, n)) = Stat::decode(bytes) {
        names.push((String::from_utf8(stat.name.clone()).unwrap(), stat.mode, stat.uid));
        bytes = &bytes[n..];
    }
    let g = b"glenda".to_vec();
    assert_eq!(
        names,
        [
            ("rules".into(), 0o600, g.clone()),
            ("send".into(), 0o200, g.clone()),
            ("seemail".into(), 0o400, g.clone()),
            ("edit".into(), 0o400, g.clone()),
            ("none".into(), 0o400, g.clone()),
            ("image".into(), 0o400, g),
        ]
    );
}

#[test]
fn the_donors_refusals() {
    let mut c = Client::new(RULES);
    assert_eq!(ename(&c.walk(1, "nosuch")), "plumb file does not exist");
    assert_eq!(ename(&c.open(1, "send", 0)), "permission denied");
    assert_eq!(ename(&c.open(2, "edit", 1)), "permission denied");
    assert_eq!(ename(&c.rpc(Msg::Topen { tag: 3, fid: 0, mode: 1 })), "permission denied");
    let create = Msg::Tcreate { tag: 3, fid: 0, name: b"web".to_vec(), perm: 0o600, mode: 0 };
    assert_eq!(ename(&c.rpc(create)), "permission denied");
    let r = c.rpc(Msg::Tauth { tag: 3, afid: 9, uname: b"glenda".to_vec(), aname: Vec::new() });
    assert_eq!(ename(&r), "plumber: authentication not required");
    let r = c.rpc(Msg::Tstat { tag: 3, fid: 0 });
    let Msg::Rstat { stat, .. } = r else { panic!("{r:?}") };
    let (stat, _) = Stat::decode(&stat).unwrap();
    assert_eq!((stat.name, stat.qid.r#type), (b".".to_vec(), Qid::QTDIR));
    assert_eq!(ename(&c.rpc(Msg::Tread { tag: 3, fid: 77, offset: 0, count: 1 })), "unknown fid");
    let r = c.rpc(Msg::Twalk { tag: 3, fid: 99, newfid: 99, wname: vec![b"x".to_vec()] });
    assert_eq!(ename(&r), "unknown fid");
}

#[test]
fn a_click_is_expanded_before_the_port_sees_it() {
    let mut c = Client::new(RULES);
    c.open(1, "send", 1);
    c.open(2, "edit", 0);
    let mut m = text("see main.c now");
    m.attr.push(Plumbattr::new("click", "6"));
    c.send(Msg::Tread { tag: 20, fid: 2, offset: 0, count: 8192 });
    c.send(Msg::Twrite { tag: 40, fid: 1, offset: 0, data: pack(&m) });
    let Msg::Rread { data, .. } = c.recv() else { panic!() };
    let got = unpack(&data).unwrap();
    assert_eq!((got.data, got.attr), (b"main.c".to_vec(), Vec::new()));
    assert!(matches!(c.recv(), Msg::Rwrite { .. }));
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

fn compound_msg(tag: u16, ops: &[Msg]) -> Msg {
    let mut op_stream = Vec::new();
    for op in ops {
        op_stream.extend_from_slice(&op.to_vec().unwrap());
    }
    Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream }
}

#[test]
fn extended_version_carries_volatility_and_rules_revokes() {
    let mut c = Client::new_extended(RULES);
    let (r, exts) = c.attach_ext(0);
    assert!(matches!(r, Msg::Rattach { .. }), "{r:?}");
    let qv = exts.qid_volatility.expect("attach volatility");
    assert_eq!(qv.class(), Some(VolatilityClass::Leased));
    assert!(qv.lease_gen > 0);

    let (r, exts) = c.walk_ext(1, 0, "rules");
    assert!(matches!(r, Msg::Rwalk { .. }), "{r:?}");
    let qv = exts.qid_volatility.expect("rules walk volatility");
    assert_eq!(qv.class(), Some(VolatilityClass::Leased));
    let (r, exts) = c.rpc_ext(Msg::Topen { tag: 3, fid: 1, mode: 0 });
    assert!(matches!(r, Msg::Ropen { .. }), "{r:?}");
    let qv = exts.qid_volatility.expect("rules open volatility");
    assert_eq!(qv.class(), Some(VolatilityClass::Leased));
    assert_eq!(qv.granted_mode, 1);
    assert_eq!(qv.lease_gen, 1);
    assert!(exts.stream_prio.is_none());

    let (r, exts) = c.walk_ext(2, 0, "edit");
    assert!(matches!(r, Msg::Rwalk { .. }), "{r:?}");
    let qv = exts.qid_volatility.expect("port walk volatility");
    assert_eq!(qv.class(), Some(VolatilityClass::Volatile));
    assert_eq!(qv.lease_gen, 0);
    assert!(exts.stream_prio.is_some());
    let (r, exts) = c.rpc_ext(Msg::Topen { tag: 3, fid: 2, mode: 0 });
    assert!(matches!(r, Msg::Ropen { .. }), "{r:?}");
    let qv = exts.qid_volatility.expect("port open volatility");
    assert_eq!(qv.class(), Some(VolatilityClass::Volatile));
    assert_eq!(qv.granted_mode, 1);
    let (tier, credit) = r9_9p::tlv::stream_prio_parts(exts.stream_prio.expect("stream mark"));
    assert_eq!(tier, 2);
    assert!(credit > 0);

    let (r, _) = c.open_ext(3, 0, "rules", 1);
    assert!(matches!(r, Msg::Ropen { .. }), "{r:?}");
    let (r, exts) = c.rpc_ext(Msg::Twrite {
        tag: 4,
        fid: 3,
        offset: 0,
        data: b"type is text\nplumb to web\n\n".to_vec(),
    });
    assert!(matches!(r, Msg::Rwrite { .. }), "{r:?}");
    assert!(!exts.qid_volatility.is_some());
    let (revoke, _) = c.recv_ext();
    match revoke {
        Msg::TleaseRevoke { qid_path, lease_gen, target_mode, .. } => {
            assert_eq!(qid_path, 1);
            assert_eq!(lease_gen, 2);
            assert_eq!(target_mode, 2);
        }
        other => panic!("expected rules lease revoke, got {other:?}"),
    }
    let (root_revoke, _) = c.recv_ext();
    match root_revoke {
        Msg::TleaseRevoke { qid_path, lease_gen, .. } => {
            assert_eq!(qid_path, 0);
            assert_eq!(lease_gen, 2);
        }
        other => panic!("expected root lease revoke, got {other:?}"),
    }
}

#[test]
fn extended_compound_reads_rules_and_root_listing() {
    let mut c = Client::new_extended(RULES);
    let (r, _) = c.attach_ext(0);
    assert!(matches!(r, Msg::Rattach { .. }), "{r:?}");

    let ops = [
        Msg::Twalk {
            tag: 10,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"rules".to_vec()],
        },
        Msg::Tstat { tag: 11, fid: FID_CURRENT },
        Msg::Topen { tag: 12, fid: FID_CURRENT, mode: 0 },
        Msg::Tread { tag: 13, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 14, fid: FID_CURRENT },
    ];
    let (reply, _) = c.rpc_ext(compound_msg(20, &ops));
    let results = compound_results(&reply);
    assert_eq!(results.len(), 5);
    match &results[1] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = Stat::decode(stat).unwrap();
            assert_eq!(record.name, b"rules");
        }
        other => panic!("expected Rstat, got {other:?}"),
    }
    match &results[3] {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("plumb to edit"), "{text}");
        }
        other => panic!("expected Rread, got {other:?}"),
    }

    let ops = [
        Msg::Twalk { tag: 30, fid: 0, newfid: FID_CURRENT, wname: Vec::new() },
        Msg::Tstat { tag: 31, fid: FID_CURRENT },
        Msg::Topen { tag: 32, fid: FID_CURRENT, mode: 0 },
        Msg::Tread { tag: 33, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: 34, fid: FID_CURRENT },
    ];
    let (reply, _) = c.rpc_ext(compound_msg(30, &ops));
    let results = compound_results(&reply);
    match &results[3] {
        Msg::Rread { data, .. } => {
            let mut rest = data.as_slice();
            let mut names = Vec::new();
            while let Some((stat, took)) = Stat::decode(rest) {
                names.push(String::from_utf8_lossy(&stat.name).into_owned());
                rest = &rest[took..];
            }
            for want in ["rules", "send", "edit"] {
                assert!(names.contains(&want.to_string()), "{names:?}");
            }
        }
        other => panic!("expected Rread, got {other:?}"),
    }

    let ops = [
        Msg::Twalk {
            tag: 40,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"nosuch".to_vec()],
        },
        Msg::Tstat { tag: 41, fid: FID_CURRENT },
    ];
    let (reply, _) = c.rpc_ext(compound_msg(40, &ops));
    match reply {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!((num_completed, status), (0, COMPOUND_ENOENT));
            assert!(result_stream.is_empty());
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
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

#[test]
fn extended_tstream_parks_for_a_port_message_and_keeps_classic_fallback() {
    let mut c = Client::new_extended(RULES);
    let (r, _) = c.attach_ext(0);
    assert!(matches!(r, Msg::Rattach { .. }), "{r:?}");
    let (r, _) = c.open_ext(1, 0, "send", 1);
    assert!(matches!(r, Msg::Ropen { .. }), "{r:?}");
    let (r, exts) = c.open_ext(2, 0, "edit", 0);
    assert!(matches!(r, Msg::Ropen { .. }), "{r:?}");
    assert!(exts.stream_prio.is_some());

    let (r, exts) = c.rpc_ext(stream_msg(30, 2, 7, 0, 0, STREAM_OPEN_READ));
    match r {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!((stream_id, chunk_seq), (7, 0));
            assert!(data.is_empty());
        }
        other => panic!("expected Rstream open, got {other:?}"),
    }
    let (tier, credit) = r9_9p::tlv::stream_prio_parts(exts.stream_prio.expect("stream credit"));
    assert_eq!(tier, 2);
    assert_eq!(credit, 64 * 1024);
    assert_eq!(
        exts.qid_volatility.unwrap().class(),
        Some(VolatilityClass::Volatile)
    );

    // A stream read with no queued message parks until the send arrives.
    c.send_ext(&stream_msg(31, 2, 7, 0, 8192, STREAM_OPEN_READ | STREAM_DATA));
    c.send_ext(&Msg::Twrite { tag: 40, fid: 1, offset: 0, data: pack(&text("main.c")) });
    let (r, exts) = c.recv_ext();
    let data = match r {
        Msg::Rstream { tag, stream_id, chunk_seq, data } => {
            assert_eq!((tag, stream_id), (31, 7));
            assert_eq!(chunk_seq, data.len() as u64);
            data
        }
        other => panic!("expected parked Rstream, got {other:?}"),
    };
    let mut want = text("main.c");
    want.dst = b"edit".to_vec();
    assert_eq!(unpack(&data), Some(want));
    let (_, left) = r9_9p::tlv::stream_prio_parts(exts.stream_prio.unwrap());
    assert_eq!(left, credit - data.len() as u32);
    let (r, _) = c.recv_ext();
    assert!(matches!(r, Msg::Rwrite { tag: 40, .. }), "{r:?}");

    let (r, exts) = c.rpc_ext(stream_msg(32, 2, 7, 0, 0, STREAM_CREDIT));
    assert!(matches!(r, Msg::Rstream { stream_id: 7, data, .. } if data.is_empty()));
    assert_eq!(
        r9_9p::tlv::stream_prio_parts(exts.stream_prio.unwrap()).1,
        credit
    );
    let (r, _) = c.rpc_ext(stream_msg(33, 2, 7, 0, 0, STREAM_FIN));
    assert!(matches!(r, Msg::Rstream { stream_id: 7, data, .. } if data.is_empty()));
    let (r, _) = c.rpc_ext(stream_msg(34, 2, 7, 0, 16, STREAM_DATA));
    match r {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"stream is not open"),
        other => panic!("expected Rerror, got {other:?}"),
    }

    // Classic Tread still works on the same port fid in an extended session.
    c.send_ext(&Msg::Tread { tag: 35, fid: 2, offset: 0, count: 8192 });
    c.send_ext(&Msg::Twrite { tag: 41, fid: 1, offset: 0, data: pack(&text("x.c")) });
    let (r, _) = c.recv_ext();
    let Msg::Rread { tag: 35, data } = r else { panic!("{r:?}") };
    let mut want = text("x.c");
    want.dst = b"edit".to_vec();
    assert_eq!(unpack(&data), Some(want));
    let (r, _) = c.recv_ext();
    assert!(matches!(r, Msg::Rwrite { tag: 41, .. }), "{r:?}");
}

#[test]
fn classic_version_fallback_keeps_classic_frames() {
    let mut c = Client::new_version(RULES, b"9P2000.L");
    let r = c.rpc(Msg::Tattach {
        tag: 1,
        fid: 0,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: Vec::new(),
    });
    assert!(matches!(r, Msg::Rattach { .. }), "{r:?}");
    let r = c.rpc(Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"edit".to_vec()] });
    assert!(matches!(r, Msg::Rwalk { .. }), "{r:?}");
    let ops = [Msg::Tstat { tag: 3, fid: FID_CURRENT }];
    let r = c.rpc(compound_msg(4, &ops));
    assert_eq!(ename(&r), "bad fcall type");
    let r = c.rpc(stream_msg(5, 1, 1, 0, 0, STREAM_OPEN_READ));
    assert_eq!(ename(&r), "bad fcall type");
}
