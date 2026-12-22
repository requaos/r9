use std::io::{self, Cursor, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

use r9_9p::{
    Exts, Msg, ORDWR, OREAD, OWRITE, STREAM_CREDIT, STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ,
    Stat, VERSION, VERSION_EXTENDED, VolatilityClass, decode_ext_msg, encode_ext_msg, read_message,
    write_message,
};
use r9_draw::geom::Point;
use r9_draw::input::{MouseEvent, encode_mouse_packet, parse_mouse_packet};
use wheelstrip::{Device, Opener, Strip, WheelStrip, parse_args};

fn ev(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

fn wire(events: &[MouseEvent]) -> Vec<u8> {
    events.iter().flat_map(|e| encode_mouse_packet(e).unwrap()).collect()
}

#[test]
fn strip_clears_wheel_bits_and_drops_wheel_only_records() {
    let mut s = Strip::default();
    let out: Vec<Option<i32>> = [
        ev(1, 1, 0, 1),
        ev(1, 1, 8, 2),
        ev(1, 1, 0, 3),
        ev(1, 1, 1, 4),
        ev(1, 1, 1 | 16, 5),
        ev(2, 1, 1 | 16, 6),
        ev(2, 1, 0, 7),
    ]
    .into_iter()
    .map(|e| s.filter(e).map(|e| e.buttons))
    .collect();
    assert_eq!(out, [Some(0), None, None, Some(1), None, Some(1), Some(0)]);
    let resize = MouseEvent { resized: true, ..ev(2, 1, 0, 8) };
    assert_eq!(s.filter(resize), Some(resize));
    assert_eq!(
        s.filter(ev(2, 1, 0, 9)).map(|e| e.msec),
        Some(9),
        "a resize forgets the last record"
    );
}

#[test]
fn arguments() {
    let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(a(&["/tmp/w"]), Ok(("/tmp/w".into(), "/dev/mouse".into())));
    assert_eq!(a(&["/tmp/w", "/dev/m"]), Ok(("/tmp/w".into(), "/dev/m".into())));
    assert!(a(&[]).is_err());
    assert!(a(&["-x"]).is_err());
    assert!(a(&["a", "b", "c"]).is_err());
}

struct Fake {
    input: Cursor<Vec<u8>>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Read for Fake {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Fake {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Conn {
    stream: UnixStream,
    opens: Arc<Mutex<Vec<u8>>>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Conn {
    fn new(source: Vec<u8>) -> Conn {
        let (mut server, stream) = UnixStream::pair().unwrap();
        let opens = Arc::new(Mutex::new(Vec::new()));
        let written = Arc::new(Mutex::new(Vec::new()));
        let (o, w) = (opens.clone(), written.clone());
        thread::spawn(move || {
            let opener: Opener = Box::new(move |access| {
                o.lock().unwrap().push(access);
                Ok(Box::new(Fake { input: Cursor::new(source.clone()), written: w.clone() })
                    as Box<dyn Device>)
            });
            r9_9p::serve(&mut server, &mut WheelStrip::new(opener))
        });
        let mut conn = Conn { stream, opens, written };
        let reply =
            conn.call(Msg::Tversion { tag: 0xffff, msize: 8216, version: VERSION.to_vec() });
        assert!(matches!(reply, Msg::Rversion { ref version, .. } if version == VERSION));
        let attach =
            Msg::Tattach { tag: 1, fid: 0, afid: !0, uname: b"glenda".to_vec(), aname: vec![] };
        assert!(matches!(conn.call(attach), Msg::Rattach { .. }));
        conn
    }

    fn call(&mut self, m: Msg) -> Msg {
        write_message(&mut self.stream, &m.to_vec().unwrap()).unwrap();
        let bytes = read_message(&mut self.stream, 1 << 16).unwrap().unwrap();
        Msg::decode(&bytes).unwrap().0
    }

    fn open_mouse(&mut self, fid: u32, mode: u8) {
        let walk = Msg::Twalk { tag: 2, fid: 0, newfid: fid, wname: vec![b"mouse".to_vec()] };
        assert!(matches!(self.call(walk), Msg::Rwalk { ref wqid, .. } if wqid.len() == 1));
        assert!(matches!(self.call(Msg::Topen { tag: 3, fid, mode }), Msg::Ropen { .. }));
    }

    fn read(&mut self, fid: u32, count: u32) -> Vec<u8> {
        match self.call(Msg::Tread { tag: 4, fid, offset: 0, count }) {
            Msg::Rread { data, .. } => data,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn mouse_reads_are_the_source_without_wheel_pulses() {
    let source = wire(&[
        ev(5, 6, 0, 1),
        ev(5, 6, 8, 2),
        ev(5, 6, 0, 3),
        ev(7, 6, 1 | 16, 4),
        ev(7, 6, 0, 5),
    ]);
    let mut c = Conn::new(source);
    c.open_mouse(1, OREAD);
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(parse_mouse_packet(&c.read(1, 49)).unwrap());
    }
    assert_eq!(got, [ev(5, 6, 0, 1), ev(7, 6, 1, 4), ev(7, 6, 0, 5)]);
    assert!(matches!(
        c.call(Msg::Tread { tag: 5, fid: 1, offset: 0, count: 49 }),
        Msg::Rerror { .. }
    ));
    assert_eq!(*c.opens.lock().unwrap(), [OREAD]);
}

#[test]
fn short_reads_carry_the_rest_of_a_record() {
    let mut c = Conn::new(wire(&[ev(1, 2, 16, 1), ev(3, 4, 4, 2)]));
    c.open_mouse(1, OREAD);
    let mut bytes = c.read(1, 10);
    assert_eq!(bytes.len(), 10);
    bytes.extend(c.read(1, 100));
    assert_eq!(parse_mouse_packet(&bytes).unwrap(), ev(1, 2, 0, 1));
    assert_eq!(parse_mouse_packet(&c.read(1, 49)).unwrap(), ev(3, 4, 4, 2));
}

#[test]
fn writes_reach_the_source_and_each_open_is_one_source_open() {
    let mut c = Conn::new(Vec::new());
    c.open_mouse(1, ORDWR);
    let data = b"m 10 20".to_vec();
    assert!(matches!(
        c.call(Msg::Twrite { tag: 6, fid: 1, offset: 0, data: data.clone() }),
        Msg::Rwrite { count: 7, .. }
    ));
    assert_eq!(*c.written.lock().unwrap(), data);
    c.open_mouse(2, OWRITE);
    assert_eq!(*c.opens.lock().unwrap(), [ORDWR, OWRITE]);
}

#[test]
fn the_root_lists_mouse_and_nothing_else_exists() {
    let mut c = Conn::new(Vec::new());
    assert!(matches!(c.call(Msg::Topen { tag: 3, fid: 0, mode: OREAD }), Msg::Ropen { .. }));
    let listing = c.read(0, 512);
    let (stat, used) = Stat::decode(&listing).unwrap();
    assert_eq!((stat.name.as_slice(), used), (&b"mouse"[..], listing.len()));
    let walk = Msg::Twalk { tag: 2, fid: 0, newfid: 9, wname: vec![b"cursor".to_vec()] };
    assert!(matches!(c.call(walk), Msg::Rerror { .. }));
    assert!(c.opens.lock().unwrap().is_empty(), "listing opens no source");
}

struct ExtConn {
    stream: UnixStream,
    opens: Arc<Mutex<Vec<u8>>>,
    written: Arc<Mutex<Vec<u8>>>,
    attach_exts: Exts,
}

impl ExtConn {
    fn new(source: Vec<u8>) -> ExtConn {
        let (mut server, stream) = UnixStream::pair().unwrap();
        let opens = Arc::new(Mutex::new(Vec::new()));
        let written = Arc::new(Mutex::new(Vec::new()));
        let (o, w) = (opens.clone(), written.clone());
        thread::spawn(move || {
            let opener: Opener = Box::new(move |access| {
                o.lock().unwrap().push(access);
                Ok(Box::new(Fake { input: Cursor::new(source.clone()), written: w.clone() })
                    as Box<dyn Device>)
            });
            r9_9p::serve(&mut server, &mut WheelStrip::new(opener))
        });
        let mut conn = ExtConn { stream, opens, written, attach_exts: Exts::default() };
        let version =
            Msg::Tversion { tag: 0xffff, msize: 8216, version: VERSION_EXTENDED.to_vec() };
        write_message(&mut conn.stream, &version.to_vec().unwrap()).unwrap();
        let bytes = read_message(&mut conn.stream, 1 << 16).unwrap().unwrap();
        let (reply, _) = Msg::decode(&bytes).unwrap();
        assert!(
            matches!(&reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED),
            "{reply:?}"
        );
        let (reply, exts) = conn.call(Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: !0,
            uname: b"glenda".to_vec(),
            aname: vec![],
        });
        assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
        conn.attach_exts = exts;
        conn
    }

    fn call(&mut self, m: Msg) -> (Msg, Exts) {
        let frame = encode_ext_msg(&m, &Exts::default()).expect("ext frame");
        write_message(&mut self.stream, &frame).unwrap();
        let bytes = read_message(&mut self.stream, 1 << 16).unwrap().unwrap();
        let (reply, frame) = decode_ext_msg(&bytes).expect("ext reply");
        (reply, frame.exts.clone())
    }
}

#[test]
fn extended_stream_serves_filtered_mouse_with_priority_and_volatile_tlv() {
    let source = wire(&[ev(5, 6, 0, 1), ev(5, 6, 8, 2), ev(5, 6, 0, 3), ev(7, 6, 1 | 16, 4)]);
    let mut c = ExtConn::new(source);
    let attach = c.attach_exts.clone();
    assert_eq!(attach.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

    let (reply, exts) =
        c.call(Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"mouse".to_vec()] });
    assert!(matches!(reply, Msg::Rwalk { ref wqid, .. } if wqid.len() == 1), "{reply:?}");
    assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

    let (reply, exts) = c.call(Msg::Topen { tag: 3, fid: 1, mode: OREAD });
    assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
    assert!(exts.stream_prio.is_some(), "Ropen must carry EXT_STREAM_PRIO");
    assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

    let handle = 1u64.to_le_bytes();
    let (reply, exts) = c.call(Msg::Tstream {
        tag: 4,
        fid_handle: handle,
        stream_id: 7,
        offset: 0,
        count: 0,
        flags: STREAM_OPEN_READ,
        data: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rstream { .. }), "{reply:?}");
    assert!(exts.stream_prio.is_some());
    assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

    let (reply, _) = c.call(Msg::Tstream {
        tag: 5,
        fid_handle: handle,
        stream_id: 7,
        offset: 0,
        count: 49,
        flags: STREAM_OPEN_READ | STREAM_DATA,
        data: Vec::new(),
    });
    let Msg::Rstream { data, .. } = reply else { panic!("expected Rstream") };
    assert_eq!(parse_mouse_packet(&data).unwrap(), ev(5, 6, 0, 1));

    let (reply, _) = c.call(Msg::Tstream {
        tag: 6,
        fid_handle: handle,
        stream_id: 7,
        offset: 49,
        count: 49,
        flags: STREAM_OPEN_READ | STREAM_DATA,
        data: Vec::new(),
    });
    let Msg::Rstream { data, .. } = reply else { panic!("expected Rstream") };
    assert_eq!(parse_mouse_packet(&data).unwrap(), ev(7, 6, 1, 4));

    let (reply, exts) = c.call(Msg::Tstream {
        tag: 7,
        fid_handle: handle,
        stream_id: 7,
        offset: 0,
        count: 8,
        flags: STREAM_CREDIT,
        data: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rstream { ref data, .. } if data.is_empty()));
    assert_eq!(exts.stream_prio.unwrap() & 0x3fff_ffff, 8);
    let (reply, _) = c.call(Msg::Tstream {
        tag: 8,
        fid_handle: handle,
        stream_id: 7,
        offset: 0,
        count: 9,
        flags: STREAM_OPEN_READ | STREAM_DATA,
        data: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rerror { ref ename, .. } if ename == b"stream credit exceeded"));

    let (reply, _) = c.call(Msg::Tstream {
        tag: 9,
        fid_handle: handle,
        stream_id: 7,
        offset: 0,
        count: 0,
        flags: STREAM_FIN,
        data: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rstream { .. }));
    assert_eq!(*c.opens.lock().unwrap(), [OREAD]);
    assert!(c.written.lock().unwrap().is_empty());
}

#[test]
fn classic_negotiation_falls_back_to_tread() {
    let mut c = Conn::new(wire(&[ev(4, 5, 16, 1)]));
    c.open_mouse(1, OREAD);
    let got = parse_mouse_packet(&c.read(1, 49)).unwrap();
    assert_eq!(got, ev(4, 5, 0, 1));
    assert_eq!(*c.opens.lock().unwrap(), [OREAD]);
}
