//! Extended `9P2000.aead-local` stream conversations and credit pacing.

use std::io::{self, Read, Write};

use audiomux::ring::PcmFormat;
use audiomux::stat::AudioStatRecord;
use audiomux::vfs::{AudioVfs, Q_AUDIO, Q_CTL};
use r9_9p::{
    Exts, FID_CURRENT, Fid, Handler, Msg, NOFID, NOTAG, ORDWR, OREAD, OWRITE, Qid, STREAM_CREDIT,
    STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, STREAM_OPEN_WRITE, STREAM_TIER_BULK, Server,
    VERSION, VERSION_EXTENDED, VolatilityClass, decode_ext_msg, encode_ext_msg, serve,
    tlv::stream_prio_parts,
};

#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = buf.len().min(self.inbox.len() - self.at);
        buf[..count].copy_from_slice(&self.inbox[self.at..self.at + count]);
        self.at += count;
        Ok(count)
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

fn format() -> PcmFormat {
    PcmFormat::new(48_000, 2, 16).unwrap()
}

fn small_format() -> PcmFormat {
    PcmFormat::new(1024, 2, 16).unwrap()
}

fn classic(msg: &Msg) -> Vec<u8> {
    msg.to_vec().unwrap()
}

fn ext(msg: &Msg, exts: &Exts) -> Vec<u8> {
    encode_ext_msg(msg, exts).unwrap()
}

fn run_framed(input: &[u8], vfs: &mut AudioVfs) -> (Msg, Vec<(Msg, Exts)>) {
    let mut connection = Duplex { inbox: input.to_vec(), ..Duplex::default() };
    serve(&mut connection, vfs).expect("a whole extended conversation");
    let mut rest = connection.outbox.as_slice();
    let (version, took) = Msg::decode(rest).expect("classic Rversion");
    rest = &rest[took..];
    let mut replies = Vec::new();
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let (msg, frame) = decode_ext_msg(&rest[..size]).expect("a whole extended reply");
        replies.push((msg, frame.exts));
        rest = &rest[size..];
    }
    (version, replies)
}

fn run_classic(input: &[u8], vfs: &mut AudioVfs) -> Vec<Msg> {
    let mut connection = Duplex { inbox: input.to_vec(), ..Duplex::default() };
    serve(&mut connection, vfs).expect("a whole classic conversation");
    let mut replies = Vec::new();
    let mut rest = connection.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole classic reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn attach(fid: u32) -> Vec<u8> {
    ext(
        &Msg::Tattach { tag: 1, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() },
        &Exts::default(),
    )
}

fn walk(tag: u16, fid: u32, newfid: u32, name: &[u8]) -> Vec<u8> {
    ext(&Msg::Twalk { tag, fid, newfid, wname: vec![name.to_vec()] }, &Exts::default())
}

fn open(tag: u16, fid: u32, mode: u8) -> Vec<u8> {
    ext(&Msg::Topen { tag, fid, mode }, &Exts::default())
}

fn stream(
    tag: u16,
    fid: u32,
    stream_id: u32,
    offset: u64,
    count: u32,
    flags: u16,
    data: Vec<u8>,
) -> Vec<u8> {
    let mut handle = [0u8; 8];
    handle[..4].copy_from_slice(&fid.to_le_bytes());
    ext(
        &Msg::Tstream { tag, fid_handle: handle, stream_id, offset, count, flags, data },
        &Exts::default(),
    )
}

fn pcm(frames: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(frames * 4);
    for frame in 0..frames {
        let sample = ((frame * 37) % 2000) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn credit_of(exts: &Exts) -> u32 {
    let prio = exts.stream_prio.expect("EXT_STREAM_PRIO");
    let (tier, credit) = stream_prio_parts(prio);
    assert_eq!(tier, STREAM_TIER_BULK as u8);
    credit
}

fn negotiate(server: &mut Server<AudioVfs>, vfs: &mut AudioVfs, msize: u32) {
    let (reply, _) = server.handle_extended(
        Msg::Tversion { tag: NOTAG, msize, version: VERSION_EXTENDED.to_vec() },
        vfs,
    );
    assert!(matches!(reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED));
    assert!(server.is_extended());
}

fn attach_server(server: &mut Server<AudioVfs>, vfs: &mut AudioVfs, fid: u32) {
    let (reply, _) = server.handle_extended(
        Msg::Tattach { tag: 1, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() },
        vfs,
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
}

fn walk_open(
    server: &mut Server<AudioVfs>,
    vfs: &mut AudioVfs,
    from: u32,
    fid: u32,
    name: &[u8],
    mode: u8,
) {
    let (reply, _) = server.handle_extended(
        Msg::Twalk { tag: 2, fid: from, newfid: fid, wname: vec![name.to_vec()] },
        vfs,
    );
    assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
    let (reply, _) = server.handle_extended(Msg::Topen { tag: 3, fid, mode }, vfs);
    assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
}

fn handle_stream(fid: u32) -> [u8; 8] {
    let mut handle = [0u8; 8];
    handle[..4].copy_from_slice(&fid.to_le_bytes());
    handle
}

fn tstream(stream_id: u32, offset: u64, count: u32, flags: u16, data: Vec<u8>) -> Msg {
    Msg::Tstream { tag: 20, fid_handle: handle_stream(2), stream_id, offset, count, flags, data }
}

#[test]
fn framed_extended_stream_open_data_credit_and_fin() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let capacity = 24_000 * 4;
    let chunk = pcm(240);
    let classic_chunk = pcm(4);
    let mut input =
        classic(&Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() });
    input.extend_from_slice(&attach(1));
    input.extend_from_slice(&walk(2, 1, 2, b"audio"));
    input.extend_from_slice(&open(3, 2, OWRITE));
    input.extend_from_slice(&stream(4, 2, 7, 0, 0, STREAM_OPEN_WRITE, Vec::new()));
    let deadline = Exts { deadline: Some(5_000_000), ..Exts::default() };
    input.extend_from_slice(
        &encode_ext_msg(
            &Msg::Tstream {
                tag: 5,
                fid_handle: handle_stream(2),
                stream_id: 7,
                offset: 0,
                count: chunk.len() as u32,
                flags: STREAM_OPEN_WRITE | STREAM_DATA,
                data: chunk.clone(),
            },
            &deadline,
        )
        .unwrap(),
    );
    input.extend_from_slice(&ext(
        &Msg::Twrite { tag: 6, fid: 2, offset: 0, data: classic_chunk.clone() },
        &Exts::default(),
    ));
    input.extend_from_slice(&stream(7, 2, 7, 0, 0, STREAM_CREDIT, Vec::new()));
    input.extend_from_slice(&stream(8, 2, 7, 0, 0, STREAM_FIN, Vec::new()));
    input.extend_from_slice(&ext(&Msg::Tclunk { tag: 9, fid: 2 }, &Exts::default()));

    let (version, replies) = run_framed(&input, &mut vfs);
    assert_eq!(
        version,
        Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() }
    );
    assert_eq!(replies.len(), 9, "{replies:?}");
    assert_eq!(replies[0].1.qid_volatility.unwrap().class, VolatilityClass::Volatile.as_byte());
    assert_eq!(replies[2].1.qid_volatility.unwrap().class, VolatilityClass::Volatile.as_byte());
    assert!(replies[2].1.stream_prio.is_some(), "Ropen marks the stream file");
    assert_eq!(stream_prio_parts(replies[2].1.stream_prio.unwrap()).0, STREAM_TIER_BULK as u8);
    match &replies[3].0 {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!(*stream_id, 7);
            assert_eq!(*chunk_seq, 0);
            assert!(data.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(credit_of(&replies[3].1), capacity);
    match &replies[4].0 {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!(*stream_id, 7);
            assert_eq!(*chunk_seq, chunk.len() as u64);
            assert!(data.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(credit_of(&replies[4].1), capacity - chunk.len() as u32);
    assert_eq!(replies[5].0, Msg::Rwrite { tag: 6, count: classic_chunk.len() as u32 });
    assert_eq!(credit_of(&replies[6].1), capacity - (chunk.len() + classic_chunk.len()) as u32);
    match &replies[7].0 {
        Msg::Rstream { stream_id, chunk_seq, .. } => {
            assert_eq!(*stream_id, 7);
            assert_eq!(*chunk_seq, chunk.len() as u64);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(credit_of(&replies[7].1), 0);
    assert_eq!(
        replies[6].0,
        Msg::Rstream { tag: 7, stream_id: 7, chunk_seq: chunk.len() as u64, data: Vec::new() }
    );
    assert_eq!(replies[8].0, Msg::Rclunk { tag: 9 });
}

#[test]
fn extended_control_lane_keeps_binary_obinary_compound_and_stat_layout() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let binary = Exts { obinary: true, ..Exts::default() };
    let mut input =
        classic(&Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() });
    input.extend_from_slice(&ext(
        &Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: b"".to_vec(),
        },
        &binary,
    ));
    input.extend_from_slice(&walk(2, 1, 2, b"audioctl"));
    input.extend_from_slice(&ext(&Msg::Topen { tag: 3, fid: 2, mode: ORDWR }, &binary));
    input.extend_from_slice(&ext(
        &Msg::Twrite { tag: 4, fid: 2, offset: 0, data: b"volume 42\n".to_vec() },
        &binary,
    ));
    input.extend_from_slice(&ext(&Msg::Tread { tag: 5, fid: 2, offset: 0, count: 4096 }, &binary));
    input.extend_from_slice(&walk(6, 1, 3, b"audiostat"));
    input.extend_from_slice(&ext(&Msg::Topen { tag: 7, fid: 3, mode: OREAD }, &binary));
    input.extend_from_slice(&ext(&Msg::Tread { tag: 8, fid: 3, offset: 0, count: 100 }, &binary));
    input.extend_from_slice(&ext(
        &Msg::Tstream {
            tag: 9,
            fid_handle: handle_stream(2),
            stream_id: 1,
            offset: 0,
            count: 0,
            flags: STREAM_OPEN_WRITE,
            data: Vec::new(),
        },
        &Exts::default(),
    ));
    let mut ops = Vec::new();
    for op in [
        Msg::Twalk { tag: 10, fid: 1, newfid: FID_CURRENT, wname: vec![b"audiostat".to_vec()] },
        Msg::Topen { tag: 11, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 12, fid: FID_CURRENT, offset: 0, count: 64 },
        Msg::Tclunk { tag: 13, fid: FID_CURRENT },
    ] {
        ops.extend_from_slice(&classic(&op));
    }
    input.extend_from_slice(&ext(&Msg::Tcompound { tag: 14, num_ops: 4, op_stream: ops }, &binary));
    input.extend_from_slice(&ext(&Msg::Tclunk { tag: 15, fid: 2 }, &Exts::default()));
    input.extend_from_slice(&ext(&Msg::Tclunk { tag: 16, fid: 1 }, &Exts::default()));

    let (_, replies) = run_framed(&input, &mut vfs);
    assert_eq!(replies.len(), 12, "{replies:?}");
    assert!(replies[0].1.obinary);
    assert_eq!(replies[0].1.qid_volatility.unwrap().class, VolatilityClass::Volatile.as_byte());
    assert!(replies[2].1.obinary);
    assert_eq!(replies[2].1.qid_volatility.unwrap().class, VolatilityClass::Volatile.as_byte());
    assert_eq!(replies[3].0, Msg::Rwrite { tag: 4, count: 10 });
    assert!(replies[3].1.obinary);
    match &replies[4].0 {
        Msg::Rread { data, .. } => {
            let text = String::from_utf8_lossy(data);
            assert!(text.contains("volume 42\n"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert!(replies[4].1.obinary);
    match &replies[7].0 {
        Msg::Rread { data, .. } => {
            assert_eq!(data.len(), 64, "the v1 record layout is unchanged");
            let record = AudioStatRecord::from_slice(data).unwrap();
            assert_eq!(record.sample_rate, 48_000);
            assert_eq!(record.channels, 2);
            assert_eq!(record.bit_depth, 16);
            assert_eq!(record.magic, *b"R9AUSTAT");
        }
        other => panic!("{other:?}"),
    }
    assert!(replies[7].1.obinary);
    assert!(
        matches!(&replies[8].0, Msg::Rerror { ename, .. } if ename == b"streams are only supported on /dev/audio")
    );
    match &replies[9].0 {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!((*num_completed, *status), (4, r9_9p::COMPOUND_OK));
            let mut results = result_stream.as_slice();
            let mut messages = Vec::new();
            while !results.is_empty() {
                let (reply, took) = Msg::decode(results).unwrap();
                messages.push(reply);
                results = &results[took..];
            }
            assert_eq!(messages.len(), 4);
            match &messages[2] {
                Msg::Rread { data, .. } => {
                    assert_eq!(data.len(), 64);
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
    assert!(replies[9].1.obinary);
}

#[test]
fn credit_is_bounded_by_ring_free_and_withholds_under_backpressure() {
    let mut vfs = AudioVfs::new(small_format()).unwrap();
    let mut server = Server::new();
    negotiate(&mut server, &mut vfs, 8192);
    attach_server(&mut server, &mut vfs, 1);
    walk_open(&mut server, &mut vfs, 1, 2, b"audio", OWRITE);

    let (reply, exts) =
        server.handle_extended(tstream(11, 0, 0, STREAM_OPEN_WRITE, Vec::new()), &mut vfs);
    assert!(matches!(reply, Msg::Rstream { stream_id: 11, chunk_seq: 0, .. }));
    assert_eq!(credit_of(&exts), 4096);
    assert_eq!(vfs.server().stream_free_bytes(1), Some(4096));

    let full = pcm(1024);
    let (reply, exts) = server.handle_extended(
        tstream(11, 0, full.len() as u32, STREAM_OPEN_WRITE | STREAM_DATA, full),
        &mut vfs,
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4096, .. }));
    assert_eq!(credit_of(&exts), 0, "a full ring withholds credit");
    assert_eq!(vfs.server().stream_free_bytes(1), Some(0));

    let (reply, _) = server.handle_extended(
        tstream(11, 4096, 4, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 4]),
        &mut vfs,
    );
    assert!(matches!(&reply, Msg::Rerror { ename, .. } if ename == b"stream credit exceeded"));
    assert_eq!(vfs.server().stream_free_bytes(1), Some(0));

    let (reply, _) = server.handle_extended(tstream(11, 0, 0, STREAM_CREDIT, Vec::new()), &mut vfs);
    assert!(matches!(&reply, Msg::Rerror { ename, .. } if ename == b"stream buffer full"));

    vfs.tick(10_000_000);
    let free = vfs.server().stream_free_bytes(1).unwrap();
    assert_eq!(free, 40);
    let (reply, exts) =
        server.handle_extended(tstream(11, 0, 0, STREAM_CREDIT, Vec::new()), &mut vfs);
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4096, .. }));
    assert_eq!(credit_of(&exts), 40);

    let (reply, exts) = server.handle_extended(
        tstream(11, 4096, 40, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 40]),
        &mut vfs,
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4136, .. }));
    assert_eq!(credit_of(&exts), 0);
    assert_eq!(vfs.server().stream_free_bytes(1), Some(0));

    let (reply, _) = server.handle_extended(
        tstream(11, 4136, 44, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 44]),
        &mut vfs,
    );
    assert!(matches!(reply, Msg::Rerror { .. }));

    let (reply, _) = server.handle_extended(tstream(11, 0, 0, STREAM_FIN, Vec::new()), &mut vfs);
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4136, .. }));
    let (reply, _) = server.handle_extended(
        tstream(11, 4136, 4, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 4]),
        &mut vfs,
    );
    assert!(matches!(&reply, Msg::Rerror { ename, .. } if ename == b"stream is not open"));
}

#[test]
fn two_concurrent_streams_have_independent_ring_credit() {
    let mut vfs = AudioVfs::new(small_format()).unwrap();
    let mut server = Server::new();
    negotiate(&mut server, &mut vfs, 8192);
    attach_server(&mut server, &mut vfs, 1);
    walk_open(&mut server, &mut vfs, 1, 2, b"audio", OWRITE);
    walk_open(&mut server, &mut vfs, 1, 3, b"audio", OWRITE);

    let (_, ext2) = server.handle_extended(
        Msg::Tstream {
            tag: 20,
            fid_handle: handle_stream(2),
            stream_id: 21,
            offset: 0,
            count: 0,
            flags: STREAM_OPEN_WRITE,
            data: Vec::new(),
        },
        &mut vfs,
    );
    let (_, ext3) = server.handle_extended(
        Msg::Tstream {
            tag: 21,
            fid_handle: handle_stream(3),
            stream_id: 22,
            offset: 0,
            count: 0,
            flags: STREAM_OPEN_WRITE,
            data: Vec::new(),
        },
        &mut vfs,
    );
    assert_eq!(credit_of(&ext2), 4096);
    assert_eq!(credit_of(&ext3), 4096);

    let (reply, _) = server.handle_extended(
        Msg::Tstream {
            tag: 22,
            fid_handle: handle_stream(2),
            stream_id: 21,
            offset: 0,
            count: 4096,
            flags: STREAM_OPEN_WRITE | STREAM_DATA,
            data: vec![0; 4096],
        },
        &mut vfs,
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4096, .. }));
    let (reply, ext3) = server.handle_extended(
        Msg::Tstream {
            tag: 23,
            fid_handle: handle_stream(3),
            stream_id: 22,
            offset: 0,
            count: 4,
            flags: STREAM_OPEN_WRITE | STREAM_DATA,
            data: vec![0; 4],
        },
        &mut vfs,
    );
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4, .. }));
    assert_eq!(credit_of(&ext3), 4092);
    assert_eq!(vfs.server().stream_free_bytes(1), Some(0));
    assert_eq!(vfs.server().stream_free_bytes(2), Some(4092));
}

#[test]
fn handler_validates_deadline_frames_capture_and_offsets() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let mut fid = Fid::new(5);
    fid.qid = Qid::new(Qid::QTFILE, 0, Q_AUDIO);
    vfs.open(&mut fid, ORDWR).unwrap();
    let capacity = vfs.server().stream_free_bytes(1).unwrap() as u32;
    assert_eq!(
        vfs.stream_open(&mut fid, 1, STREAM_OPEN_READ | STREAM_OPEN_WRITE, 0).unwrap(),
        capacity
    );
    assert_eq!(
        vfs.stream_open(&mut fid, 1, STREAM_OPEN_WRITE, 0).unwrap_err(),
        "stream is already open"
    );

    let capture = vfs.stream_read(&mut fid, 1, 0, 16, Some(1_000_000)).unwrap();
    assert_eq!(capture, vec![0u8; 16]);
    assert_eq!(
        vfs.stream_read(&mut fid, 1, 16, 4, Some(0)).unwrap_err(),
        "stream deadline expired"
    );
    assert_eq!(vfs.stream_write(&mut fid, 1, 0, &[0; 4], Some(1)).unwrap(), 4);
    assert_eq!(
        vfs.stream_write(&mut fid, 1, 8, &[0; 4], None).unwrap_err(),
        "stream write cursor mismatch"
    );
    assert_eq!(
        vfs.stream_write(&mut fid, 1, 4, &[0; 5], None).unwrap_err(),
        "stream write is not a whole number of sample frames"
    );
    let free = vfs.server().stream_free_bytes(1).unwrap();
    assert_eq!(free, capacity as usize - 4);
    assert_eq!(vfs.stream_credit(&mut fid, 1, 0).unwrap() as usize, free);
    assert_eq!(
        vfs.stream_write(&mut fid, 1, 4, &vec![0; free + 4], None).unwrap_err(),
        "stream buffer full"
    );
    vfs.stream_fin(&mut fid, 1).unwrap();
    assert_eq!(vfs.stream_credit(&mut fid, 1, 0).unwrap_err(), "stream is not open");

    let mut write_only = Fid::new(6);
    write_only.qid = Qid::new(Qid::QTFILE, 0, Q_AUDIO);
    vfs.open(&mut write_only, OWRITE).unwrap();
    assert_eq!(
        vfs.stream_open(&mut write_only, 2, STREAM_OPEN_READ, 0).unwrap_err(),
        "stream is not open for reading"
    );
    assert!(vfs.stream_open(&mut write_only, 2, STREAM_OPEN_WRITE, 0).is_ok());

    let mut ctl = Fid::new(7);
    ctl.qid = Qid::new(Qid::QTFILE, 0, Q_CTL);
    vfs.open(&mut ctl, ORDWR).unwrap();
    assert_eq!(
        vfs.stream_open(&mut ctl, 3, STREAM_OPEN_WRITE, 0).unwrap_err(),
        "streams are only supported on /dev/audio"
    );
}

#[test]
fn server_refuses_count_payload_mismatch_and_unaligned_frames() {
    let mut vfs = AudioVfs::new(small_format()).unwrap();
    let mut server = Server::new();
    negotiate(&mut server, &mut vfs, 8192);
    attach_server(&mut server, &mut vfs, 1);
    walk_open(&mut server, &mut vfs, 1, 2, b"audio", OWRITE);
    let (reply, _) =
        server.handle_extended(tstream(11, 0, 0, STREAM_OPEN_WRITE, Vec::new()), &mut vfs);
    assert!(matches!(reply, Msg::Rstream { .. }));

    let (reply, _) = server.handle_extended(
        tstream(11, 0, 4, STREAM_OPEN_WRITE | STREAM_DATA, b"abc".to_vec()),
        &mut vfs,
    );
    assert!(
        matches!(&reply, Msg::Rerror { ename, .. } if ename == b"stream write count does not match the payload")
    );
    assert_eq!(vfs.server().stream_free_bytes(1), Some(4096));

    let (reply, _) = server
        .handle_extended(tstream(11, 0, 6, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 6]), &mut vfs);
    assert!(
        matches!(&reply, Msg::Rerror { ename, .. } if ename == b"stream write is not a whole number of sample frames")
    );
    assert_eq!(vfs.server().stream_free_bytes(1), Some(4096));

    let (reply, exts) = server
        .handle_extended(tstream(11, 0, 4, STREAM_OPEN_WRITE | STREAM_DATA, vec![0; 4]), &mut vfs);
    assert!(matches!(reply, Msg::Rstream { chunk_seq: 4, .. }));
    assert_eq!(credit_of(&exts), 4092);
}

#[test]
fn framed_capture_read_returns_silence_bounded_by_count() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let capacity = 24_000 * 4;
    let mut input =
        classic(&Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() });
    input.extend_from_slice(&attach(1));
    input.extend_from_slice(&walk(2, 1, 2, b"audio"));
    input.extend_from_slice(&open(3, 2, ORDWR));
    input.extend_from_slice(&stream(4, 2, 9, 0, 0, STREAM_OPEN_READ, Vec::new()));
    input.extend_from_slice(&stream(5, 2, 9, 0, 128, STREAM_OPEN_READ | STREAM_DATA, Vec::new()));
    input.extend_from_slice(&stream(6, 2, 9, 0, 0, STREAM_FIN, Vec::new()));
    input.extend_from_slice(&ext(&Msg::Tclunk { tag: 7, fid: 2 }, &Exts::default()));
    let (_, replies) = run_framed(&input, &mut vfs);
    assert_eq!(replies.len(), 7, "{replies:?}");
    assert_eq!(credit_of(&replies[3].1), capacity);
    match &replies[4].0 {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!(*stream_id, 9);
            assert_eq!(*chunk_seq, 128);
            assert_eq!(data, &vec![0u8; 128]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(credit_of(&replies[4].1), capacity - 128);
    assert!(matches!(&replies[5].0, Msg::Rstream { data, .. } if data.is_empty()));
    assert_eq!(credit_of(&replies[5].1), 0);
}

#[test]
fn classic_9p2000_fallback_still_works_and_refuses_streams() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let chunk = pcm(4);
    let mut input = classic(&Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() });
    input.extend_from_slice(&classic(&Msg::Tattach {
        tag: 1,
        fid: 1,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: b"".to_vec(),
    }));
    input.extend_from_slice(&classic(&Msg::Twalk {
        tag: 2,
        fid: 1,
        newfid: 2,
        wname: vec![b"audio".to_vec()],
    }));
    input.extend_from_slice(&classic(&Msg::Topen { tag: 3, fid: 2, mode: OWRITE }));
    input.extend_from_slice(&classic(&Msg::Twrite {
        tag: 4,
        fid: 2,
        offset: 0,
        data: chunk.clone(),
    }));
    input.extend_from_slice(&classic(&Msg::Twalk {
        tag: 5,
        fid: 1,
        newfid: 3,
        wname: vec![b"audio".to_vec()],
    }));
    input.extend_from_slice(&classic(&Msg::Topen { tag: 6, fid: 3, mode: ORDWR }));
    input.extend_from_slice(&classic(&Msg::Tread { tag: 7, fid: 3, offset: 0, count: 8 }));
    input.extend_from_slice(&classic(&Msg::Tstream {
        tag: 8,
        fid_handle: handle_stream(2),
        stream_id: 1,
        offset: 0,
        count: 0,
        flags: STREAM_OPEN_WRITE,
        data: Vec::new(),
    }));
    input.extend_from_slice(&classic(&Msg::Tclunk { tag: 9, fid: 2 }));
    input.extend_from_slice(&classic(&Msg::Tclunk { tag: 10, fid: 3 }));
    let replies = run_classic(&input, &mut vfs);
    assert_eq!(replies.len(), 11, "{replies:?}");
    assert_eq!(replies[0], Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() });
    assert_eq!(replies[4], Msg::Rwrite { tag: 4, count: chunk.len() as u32 });
    assert_eq!(replies[7], Msg::Rread { tag: 7, data: vec![0u8; 8] });
    assert!(matches!(&replies[8], Msg::Rerror { ename, .. } if ename == b"bad fcall type"));
}
