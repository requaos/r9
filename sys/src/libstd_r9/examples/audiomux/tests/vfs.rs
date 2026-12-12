//! Full 9P2000 conversations over `/dev/audio`, `/dev/audioctl` and
//! `/dev/audiostat`.

use std::io::{self, Read, Write};

use audiomux::ring::PcmFormat;
use audiomux::stat::AudioStatRecord;
use audiomux::sync::{AudioSink, SimSink};
use audiomux::vfs::{AudioVfs, Q_AUDIO, Q_CTL, Q_ROOT, Q_STAT};
use r9_9p::{Fid, Handler, Msg, NOFID, NOTAG, ORDWR, OREAD, OWRITE, Qid, Stat, VERSION, serve};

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

fn wire(requests: &[Msg]) -> Vec<u8> {
    let mut stream = Vec::new();
    for request in requests {
        stream.extend_from_slice(&request.to_vec().unwrap());
    }
    stream
}

fn talk(requests: &[Msg], vfs: &mut AudioVfs) -> Vec<Msg> {
    let mut connection = Duplex { inbox: wire(requests), ..Duplex::default() };
    serve(&mut connection, vfs).expect("a whole conversation");
    let mut replies = Vec::new();
    let mut rest = connection.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn attach(fid: u32, tag: u16) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() }
}

fn walk(tag: u16, fid: u32, newfid: u32, name: &[u8]) -> Msg {
    Msg::Twalk { tag, fid, newfid, wname: vec![name.to_vec()] }
}

fn error(tag: u16, words: &str) -> Msg {
    Msg::Rerror { tag, ename: words.as_bytes().to_vec() }
}

fn version() -> Msg {
    Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() }
}

fn text(reply: &Msg) -> String {
    match reply {
        Msg::Rread { data, .. } => String::from_utf8_lossy(data).into_owned(),
        other => panic!("not a read: {other:?}"),
    }
}

fn data(reply: &Msg) -> &[u8] {
    match reply {
        Msg::Rread { data, .. } => data,
        other => panic!("not a read: {other:?}"),
    }
}

fn pcm(frames: usize) -> Vec<u8> {
    let step = 2.0 * std::f64::consts::PI * 440.0 / 48_000.0;
    let mut bytes = Vec::with_capacity(frames * 4);
    for frame in 0..frames {
        let sample = ((frame as f64 * step).sin() * 10_000.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[test]
fn one_conversation_reaches_all_three_files() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let audio = pcm(480);
    let requests = vec![
        version(),
        attach(0, 1),
        walk(2, 0, 1, b"audio"),
        Msg::Topen { tag: 3, fid: 1, mode: OWRITE },
        walk(4, 0, 2, b"audioctl"),
        Msg::Topen { tag: 5, fid: 2, mode: ORDWR },
        Msg::Twrite {
            tag: 6,
            fid: 2,
            offset: 0,
            data: b"volume 55\nadd-sink desk 8 35\n".to_vec(),
        },
        walk(7, 0, 3, b"audiostat"),
        Msg::Topen { tag: 8, fid: 3, mode: OREAD },
        Msg::Tread { tag: 9, fid: 3, offset: 0, count: 100 },
        Msg::Tread { tag: 10, fid: 3, offset: 64, count: 4096 },
        Msg::Tread { tag: 11, fid: 2, offset: 0, count: 4096 },
        Msg::Twrite { tag: 12, fid: 1, offset: 0, data: audio.clone() },
        Msg::Tstat { tag: 13, fid: 3 },
        Msg::Tclunk { tag: 14, fid: 1 },
        Msg::Tclunk { tag: 15, fid: 2 },
        Msg::Tclunk { tag: 16, fid: 3 },
    ];
    let replies = talk(&requests, &mut vfs);
    assert_eq!(replies.len(), 17, "{replies:?}");

    assert_eq!(replies[0], Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() });
    assert_eq!(replies[1], Msg::Rattach { tag: 1, qid: Qid::new(Qid::QTDIR, 0, Q_ROOT) });
    assert_eq!(replies[2], Msg::Rwalk { tag: 2, wqid: vec![Qid::new(Qid::QTFILE, 0, Q_AUDIO)] });
    assert_eq!(
        replies[3],
        Msg::Ropen { tag: 3, qid: Qid::new(Qid::QTFILE, 0, Q_AUDIO), iounit: 0 }
    );
    assert_eq!(replies[4], Msg::Rwalk { tag: 4, wqid: vec![Qid::new(Qid::QTFILE, 0, Q_CTL)] });
    assert_eq!(replies[5], Msg::Ropen { tag: 5, qid: Qid::new(Qid::QTFILE, 0, Q_CTL), iounit: 0 });
    assert_eq!(replies[6], Msg::Rwrite { tag: 6, count: 29 });
    assert_eq!(replies[7], Msg::Rwalk { tag: 7, wqid: vec![Qid::new(Qid::QTFILE, 0, Q_STAT)] });
    assert_eq!(replies[8], Msg::Ropen { tag: 8, qid: Qid::new(Qid::QTFILE, 0, Q_STAT), iounit: 0 });

    let binary = data(&replies[9]);
    assert_eq!(binary.len(), 64, "binary reads stop at the record's end");
    let record = AudioStatRecord::from_slice(binary).unwrap();
    assert_eq!(record.sample_rate, 48_000);
    assert_eq!(record.channels, 2);
    assert_eq!(record.bit_depth, 16);
    assert_eq!(record.dac_buffered_frames, 1440, "the 30 ms safety lead");
    assert_eq!(record.dac_ring_capacity, 9600);
    assert_eq!(record.clock_drift_ppb, 35);
    assert_eq!(record.cumulative_underruns, 0);
    assert_eq!(record.magic, *b"R9AUSTAT");

    let status = text(&replies[10]);
    assert!(status.starts_with("format 48000/2/16\n"), "{status}");
    assert!(status.contains("buffered_frames 1440\n"), "{status}");
    assert!(status.contains("buffered_ms 30.000\n"), "{status}");
    assert!(status.contains("ring_capacity 9600\n"), "{status}");
    assert!(status.contains("drift_ppb +35\n"), "{status}");

    let ctl = text(&replies[11]);
    assert!(ctl.contains("speed 48000\n"), "{ctl}");
    assert!(ctl.contains("channels 2\n"), "{ctl}");
    assert!(ctl.contains("bits 16\n"), "{ctl}");
    assert!(ctl.contains("volume 55\n"), "{ctl}");
    assert!(ctl.contains("sinks 1\n"), "{ctl}");
    assert!(ctl.contains("sink desk rtt_ms=8 drift_ppb=35 volume=55\n"), "{ctl}");

    assert_eq!(replies[12], Msg::Rwrite { tag: 12, count: audio.len() as u32 });
    match &replies[13] {
        Msg::Rstat { stat, .. } => {
            let (parsed, _) = Stat::decode(stat).expect("a stat record");
            assert_eq!(parsed.name, b"audiostat");
            assert_eq!(parsed.qid.path, Q_STAT);
            assert_eq!(parsed.length, 64 + status.len() as i64);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(replies[14], Msg::Rclunk { tag: 14 });
    assert_eq!(replies[15], Msg::Rclunk { tag: 15 });
    assert_eq!(replies[16], Msg::Rclunk { tag: 16 });
    assert_eq!(vfs.server().sink_names(), vec!["desk"], "clunk closed the audio stream only");
}

#[test]
fn the_root_lists_the_three_files_and_refuses_bad_opens() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let requests = vec![
        version(),
        attach(0, 1),
        walk(2, 0, 1, b"nope"),
        walk(3, 0, 2, b"audio"),
        Msg::Topen { tag: 4, fid: 2, mode: OREAD },
        walk(5, 0, 3, b"audiostat"),
        Msg::Topen { tag: 6, fid: 3, mode: OWRITE },
        Msg::Topen { tag: 7, fid: 0, mode: OREAD },
        Msg::Tread { tag: 8, fid: 0, offset: 0, count: 8192 },
        Msg::Tstat { tag: 9, fid: 0 },
        Msg::Tclunk { tag: 10, fid: 0 },
    ];
    let replies = talk(&requests, &mut vfs);
    assert_eq!(replies.len(), 11, "{replies:?}");
    assert_eq!(replies[1], Msg::Rattach { tag: 1, qid: Qid::new(Qid::QTDIR, 0, Q_ROOT) });
    assert_eq!(replies[2], error(2, "file does not exist: nope"));
    assert_eq!(replies[3], Msg::Rwalk { tag: 3, wqid: vec![Qid::new(Qid::QTFILE, 0, Q_AUDIO)] });
    assert_eq!(replies[4], error(4, "permission denied"));
    assert_eq!(replies[5], Msg::Rwalk { tag: 5, wqid: vec![Qid::new(Qid::QTFILE, 0, Q_STAT)] });
    assert_eq!(replies[6], error(6, "permission denied"));
    assert_eq!(replies[7], Msg::Ropen { tag: 7, qid: Qid::new(Qid::QTDIR, 0, Q_ROOT), iounit: 0 });

    let listing = data(&replies[8]);
    let mut names = Vec::new();
    let mut at = 0;
    while at < listing.len() {
        let (entry, took) = Stat::decode(&listing[at..]).expect("a directory entry");
        names.push(String::from_utf8_lossy(&entry.name).into_owned());
        at += took;
    }
    assert_eq!(names, vec![".", "..", "audio", "audioctl", "audiostat"]);
    match &replies[9] {
        Msg::Rstat { stat, .. } => {
            let (root, _) = Stat::decode(stat).unwrap();
            assert_eq!(root.name, b"/");
            assert!(root.qid.is_dir());
            assert_ne!(root.mode & r9_9p::DMDIR, 0);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(replies[10], Msg::Rclunk { tag: 10 });
}

#[test]
fn audioctl_configures_the_format_and_the_sink_set() {
    let mut vfs = AudioVfs::new(format()).unwrap();
    let requests = vec![
        version(),
        attach(0, 1),
        walk(2, 0, 1, b"audioctl"),
        Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
        Msg::Twrite {
            tag: 4,
            fid: 1,
            offset: 0,
            data: b"speed 44100\nchannels 1\nbits 24\n".to_vec(),
        },
        Msg::Tread { tag: 5, fid: 1, offset: 0, count: 4096 },
        Msg::Twrite {
            tag: 6,
            fid: 1,
            offset: 0,
            data: b"add-sink desk 25 -40 12\nadd-sink kitchen 8 35\n".to_vec(),
        },
        Msg::Tread { tag: 7, fid: 1, offset: 0, count: 4096 },
        Msg::Twrite { tag: 8, fid: 1, offset: 0, data: b"remove-sink desk\n".to_vec() },
        Msg::Tread { tag: 9, fid: 1, offset: 0, count: 4096 },
        Msg::Twrite { tag: 10, fid: 1, offset: 0, data: b"speed 48000\n".to_vec() },
        Msg::Twrite { tag: 11, fid: 1, offset: 0, data: b"volume 101\n".to_vec() },
        Msg::Twrite { tag: 12, fid: 1, offset: 0, data: b"nonsense\n".to_vec() },
    ];
    let replies = talk(&requests, &mut vfs);
    assert_eq!(replies.len(), 13, "{replies:?}");
    let configured = text(&replies[5]);
    assert!(configured.starts_with("speed 44100\nchannels 1\nbits 24\n"), "{configured}");
    let both = text(&replies[7]);
    assert!(both.contains("sinks 2\n"), "{both}");
    assert!(both.contains("sink desk rtt_ms=25 drift_ppb=-40 volume=100\n"), "{both}");
    assert!(both.contains("sink kitchen rtt_ms=8 drift_ppb=35 volume=100\n"), "{both}");
    let one = text(&replies[9]);
    assert!(one.contains("sinks 1\n"), "{one}");
    assert!(!one.contains("sink desk"), "{one}");
    assert!(one.contains("sink kitchen"), "{one}");
    assert_eq!(
        replies[10],
        error(10, "audioctl: format cannot change while streams or sinks are active")
    );
    assert_eq!(replies[11], Msg::Rwrite { tag: 11, count: 11 });
    assert!(vfs.server().volume() == 100, "volume clamps to 100");
    assert_eq!(replies[12], error(12, "audioctl: unknown command nonsense"));
}

#[test]
fn heterogeneous_sinks_report_their_own_telemetry() {
    let sheds: Vec<Box<dyn AudioSink>> = vec![
        Box::new(SimSink::new("desk", format(), 9600, 8_000_000, 35, 4_000_000).unwrap()),
        Box::new(SimSink::new("kitchen", format(), 9600, 25_000_000, -40, 12_000_000).unwrap()),
    ];
    let mut vfs = AudioVfs::with_sinks(format(), sheds).unwrap();
    assert_eq!(vfs.server().sink_names(), vec!["desk", "kitchen"]);
    let desk = vfs.server().stat_for("desk").unwrap();
    let kitchen = vfs.server().stat_for("kitchen").unwrap();
    assert_eq!(desk.clock_drift_ppb, 35);
    assert_eq!(kitchen.clock_drift_ppb, -40);
    assert!(desk.dac_buffered_frames > 0);
    assert!(kitchen.dac_buffered_frames > 0);
    assert!(desk.dac_buffered_frames > kitchen.dac_buffered_frames);
    assert!(vfs.server().stat_for("missing").is_none());

    let mut audio = Fid::new(7);
    audio.qid = Qid::new(Qid::QTFILE, 0, Q_AUDIO);
    vfs.open(&mut audio, OWRITE).unwrap();
    let wrote = vfs.write(&mut audio, 0, &pcm(480)).unwrap();
    assert_eq!(wrote, 1920);
    for _ in 0..10 {
        vfs.tick(10_000_000);
    }
    let after = vfs.server().stat_for("desk").unwrap();
    assert_eq!(after.cumulative_underruns, 0);
    assert!(after.dac_buffered_frames > 0);
    vfs.clunked(audio);
}
