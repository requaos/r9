//! The paqfs tree through 9P2000, over TCP: walk, open, read, readdir and
//! stat, and the donor's word for every mutation.

mod fixture;

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::thread;

use paqfs::PaqFs;
use paqfs::image::Archive;
use r9_9p::{
    COMPOUND_OK, DMDIR, Exts, FID_CURRENT, Msg, NOFID, NOTAG, ORCLOSE, ORDWR, OREAD, OTRUNC,
    OWRITE, Qid, Stat, VERSION_EXTENDED, VolatilityClass, decode_ext_msg, encode_ext_msg,
    read_message, write_message,
};

struct Client {
    stream: TcpStream,
    tag: u16,
}

impl Client {
    fn start(blocksize: usize, compress: bool) -> (Client, Vec<u8>) {
        let image = fixture::build(blocksize, compress);
        let archive = Archive::open(image.clone()).unwrap();
        let fs = PaqFs::open(archive).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut fs = fs;
            let _ = r9_9p::serve(&mut stream, &mut fs);
        });
        (Client { stream: TcpStream::connect(address).unwrap(), tag: 1 }, image)
    }

    fn call(&mut self, message: Msg) -> Msg {
        let bytes = message.to_vec().expect("a message");
        write_message(&mut self.stream, &bytes).unwrap();
        self.stream.flush().unwrap();
        let bytes = read_message(&mut self.stream, 256 * 1024).unwrap().expect("a reply");
        Msg::decode(&bytes).expect("a decoding reply").0
    }

    fn tag(&mut self) -> u16 {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        tag
    }

    fn version(&mut self) {
        let tag = self.tag();
        match self.call(Msg::Tversion { tag, msize: 128 * 1024, version: b"9P2000".to_vec() }) {
            Msg::Rversion { .. } => {}
            other => panic!("version answered {other:?}"),
        }
    }

    fn attach(&mut self, fid: u32) -> Qid {
        let tag = self.tag();
        match self.call(Msg::Tattach {
            tag,
            fid,
            afid: r9_9p::NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        }) {
            Msg::Rattach { qid, .. } => qid,
            other => panic!("attach answered {other:?}"),
        }
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[&[u8]]) -> Result<Vec<Qid>, String> {
        let tag = self.tag();
        match self.call(Msg::Twalk {
            tag,
            fid,
            newfid,
            wname: names.iter().map(|n| n.to_vec()).collect(),
        }) {
            Msg::Rwalk { wqid, .. } => Ok(wqid),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("walk answered {other:?}"),
        }
    }

    fn open(&mut self, fid: u32, mode: u8) -> Result<Qid, String> {
        let tag = self.tag();
        match self.call(Msg::Topen { tag, fid, mode }) {
            Msg::Ropen { qid, .. } => Ok(qid),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("open answered {other:?}"),
        }
    }

    fn read(&mut self, fid: u32, offset: i64, count: u32) -> Result<Vec<u8>, String> {
        let tag = self.tag();
        match self.call(Msg::Tread { tag, fid, offset, count }) {
            Msg::Rread { data, .. } => Ok(data),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("read answered {other:?}"),
        }
    }

    fn stat(&mut self, fid: u32) -> Result<Stat, String> {
        let tag = self.tag();
        match self.call(Msg::Tstat { tag, fid }) {
            Msg::Rstat { stat, .. } => Ok(Stat::decode(&stat).unwrap().0),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("stat answered {other:?}"),
        }
    }

    fn create(&mut self, fid: u32) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Tcreate { tag, fid, name: b"new".to_vec(), perm: 0o666, mode: OREAD })
        {
            Msg::Rcreate { .. } => Ok(()),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("create answered {other:?}"),
        }
    }

    fn remove(&mut self, fid: u32) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Tremove { tag, fid }) {
            Msg::Rremove { .. } => Ok(()),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("remove answered {other:?}"),
        }
    }

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        match self.call(Msg::Tclunk { tag, fid }) {
            Msg::Rclunk { .. } => {}
            other => panic!("clunk answered {other:?}"),
        }
    }
}

fn setup(blocksize: usize, compress: bool) -> Client {
    let (mut client, _) = Client::start(blocksize, compress);
    client.version();
    client.attach(1);
    client
}

fn names(listing: &[u8]) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    let mut at = 0;
    while at < listing.len() {
        let (stat, took) = Stat::decode(&listing[at..]).unwrap();
        assert!(r9_9p::stat_check(&listing[at..at + took]));
        names.push(stat.name);
        at += took;
    }
    names
}

#[test]
fn the_root_and_its_files_read() {
    let mut client = setup(512, false);
    let stat = client.stat(1).unwrap();
    assert_eq!(stat.name, b"root");
    assert_eq!(stat.mode, DMDIR | 0o755);
    assert_eq!(stat.uid, b"glenda");
    assert_eq!(stat.gid, b"glenda");
    assert_eq_qid_dir(stat.qid);

    assert_eq!(client.walk(1, 2, &[b"hello"]).unwrap().len(), 1);
    let hello = client.stat(2).unwrap();
    assert_eq!(hello.length, 13);
    assert_eq!(hello.mtime, 1_001);
    client.open(2, OREAD).unwrap();
    assert_eq!(client.read(2, 0, 100).unwrap(), b"hello, paqfs\n");
    assert_eq!(client.read(2, 13, 100).unwrap(), b"");
    assert_eq!(client.read(2, 7, 100).unwrap(), b"paqfs\n");
    client.clunk(2);

    client.walk(1, 3, &[b"empty"]).unwrap();
    client.open(3, OREAD).unwrap();
    assert_eq!(client.read(3, 0, 100).unwrap(), b"");
    assert_eq!(client.stat(3).unwrap().length, 0);
}

fn assert_eq_qid_dir(qid: Qid) {
    assert_eq!(qid.r#type & Qid::QTDIR, Qid::QTDIR);
}

#[test]
fn nested_directories_walk_and_list() {
    let mut client = setup(512, true);
    assert_eq!(client.walk(1, 2, &[b"sub"]).unwrap().len(), 1);
    let sub = client.stat(2).unwrap();
    assert!(sub.qid.is_dir());
    assert_eq!(sub.name, b"sub");
    client.open(2, OREAD).unwrap();
    let listing = client.read(2, 0, 4096).unwrap();
    assert_eq!(names(&listing), vec![b"deep.txt".to_vec()]);
    client.clunk(2);

    let qids = client.walk(1, 4, &[b"sub", b"deep.txt"]).unwrap();
    assert_eq!(qids.len(), 2);
    client.open(4, OREAD).unwrap();
    let mut read = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = client.read(4, offset, 333).unwrap();
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as i64;
        read.extend_from_slice(&chunk);
    }
    assert_eq!(read.len(), 1_100);
    assert_eq!(read, fixture::deep_bytes(1_100));
    assert_eq!(client.read(4, 1_000, 1_000).unwrap(), fixture::deep_bytes(1_100)[1_000..]);
}

#[test]
fn a_directory_read_is_stat_records_and_stops_on_boundaries() {
    let mut client = setup(1_024, true);
    let stat = client.stat(1).unwrap();
    assert!(stat.qid.is_dir());
    client.open(1, OREAD).unwrap();
    let first = client.read(1, 0, 72).unwrap();
    assert!(r9_9p::stat_check(&first), "one record");
    assert_eq!(names(&first), vec![b"hello".to_vec()]);
    let rest = client.read(1, first.len() as i64, 100_000).unwrap();
    let mut all = first;
    all.extend_from_slice(&rest);
    assert_eq!(
        names(&all),
        vec![b"hello".to_vec(), b"empty".to_vec(), b"sub".to_vec(), b"big.bin".to_vec()]
    );
    // A mid-record offset was never handed out by the server.
    assert_eq!(client.read(1, 1, 100).unwrap_err(), "bad offset");
}

#[test]
fn the_root_listing_carries_each_entry_s_own_stat() {
    let mut client = setup(512, false);
    client.open(1, OREAD).unwrap();
    let listing = client.read(1, 0, 100_000).unwrap();
    let mut at = 0;
    let mut stats = Vec::new();
    while at < listing.len() {
        let (stat, took) = Stat::decode(&listing[at..]).unwrap();
        stats.push(stat);
        at += took;
    }
    assert_eq!(stats[0].name, b"hello");
    assert_eq!(stats[0].mode, 0o644);
    assert_eq!(stats[1].name, b"empty");
    assert_eq!(stats[1].mode, 0o600);
    assert_eq!(stats[2].name, b"sub");
    assert_eq!(stats[2].mode, DMDIR | 0o755);
    assert_eq!(stats[3].name, b"big.bin");
    assert_eq!(stats[3].length, 2_500);
    assert_eq!(stats[3].muid, b"glenda");
}

#[test]
fn a_big_file_reads_across_blocks_at_arbitrary_offsets() {
    let mut client = setup(512, true);
    client.walk(1, 2, &[b"big.bin"]).unwrap();
    client.open(2, OREAD).unwrap();
    assert_eq!(client.stat(2).unwrap().length, 2_500);
    let all = fixture::deep_bytes(2_500);
    for (offset, count) in
        [(0, 1), (0, 511), (1, 511), (510, 4), (511, 512), (700, 900), (2_000, 1_000)]
    {
        let got = client.read(2, offset, count as u32).unwrap();
        let want = &all[offset as usize..(offset as usize + count).min(all.len())];
        assert_eq!(got, want, "at {offset} for {count}");
    }
    assert_eq!(client.read(2, 2_500, 10).unwrap(), b"");
    assert_eq!(client.read(2, 2_501, 10).unwrap(), b"");
}

#[test]
fn mutations_are_refused_with_read_only_file_system() {
    let mut client = setup(512, false);
    assert_eq!(client.create(1).unwrap_err(), "read only file system");
    client.walk(1, 2, &[b"hello"]).unwrap();
    assert_eq!(client.open(2, OWRITE).unwrap_err(), "read only file system");
    assert_eq!(client.open(2, ORDWR).unwrap_err(), "read only file system");
    assert_eq!(client.open(2, OREAD | OTRUNC).unwrap_err(), "read only file system");
    assert_eq!(client.open(2, OREAD | ORCLOSE).unwrap_err(), "read only file system");
    client.clunk(2);

    client.walk(1, 3, &[b"hello"]).unwrap();
    assert_eq!(client.remove(3).unwrap_err(), "read only file system");
    client.walk(1, 4, &[b"sub"]).unwrap();
    let stat = Stat {
        r#type: 0xffff,
        dev: u32::MAX,
        qid: Qid::new(0xff, u32::MAX, u64::MAX),
        mode: u32::MAX,
        atime: u32::MAX,
        mtime: 5,
        length: -1,
        name: Vec::new(),
        uid: Vec::new(),
        gid: Vec::new(),
        muid: Vec::new(),
    };
    let tag = client.tag();
    match client.call(Msg::Twstat { tag, fid: 4, stat: stat.to_vec().unwrap() }) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"read only file system"),
        other => panic!("wstat answered {other:?}"),
    }
    // The file is still there.
    client.walk(1, 5, &[b"hello"]).unwrap();
    assert_eq!(client.stat(5).unwrap().length, 13);
}

#[test]
fn missing_names_and_non_directories_speak_the_donor_words() {
    let mut client = setup(512, false);
    assert_eq!(client.walk(1, 2, &[b"nope"]).unwrap_err(), "file does not exist");
    client.walk(1, 3, &[b"hello"]).unwrap();
    assert_eq!(client.walk(3, 4, &[b"inside"]).unwrap_err(), "walk in non-directory");
    // A partial walk answers its qids and a later name is not found.
    let qids = client.walk(1, 5, &[b"sub", b"nope"]).unwrap();
    assert_eq!(qids.len(), 1);
}

#[test]
fn deflate_and_no_enc_blocks_both_serve_the_same_tree() {
    for compress in [false, true] {
        let mut client = setup(512, compress);
        client.walk(1, 2, &[b"sub", b"deep.txt"]).unwrap();
        client.open(2, OREAD).unwrap();
        let got = client.read(2, 0, 2_000).unwrap();
        assert_eq!(got, fixture::deep_bytes(1_100), "compress {compress}");
    }
}

#[test]
fn the_big_header_and_block_forms_read_too() {
    for compress in [false, true] {
        let mut client = setup(65_536, compress);
        client.walk(1, 2, &[b"big.bin"]).unwrap();
        client.open(2, OREAD).unwrap();
        assert_eq!(client.read(2, 0, 2_500).unwrap(), fixture::deep_bytes(2_500));
    }
}

#[test]
fn the_trailer_sha1_is_checked_and_a_corrupt_block_is_refused() {
    let (_, image) = Client::start(512, true);
    let archive = Archive::open(image.clone()).unwrap();
    assert!(archive.verify_sha1());
    let mut corrupt = image;
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xff;
    assert!(!Archive::open(corrupt).unwrap().verify_sha1());

    // Break the root block's adler32: the trailer's root offset plus the
    // block header's eighth byte.
    let (_, image) = Client::start(512, false);
    let mut corrupt = image;
    let trailer = corrupt.len() - 28;
    let root = u32::from_be_bytes(corrupt[trailer + 4..trailer + 8].try_into().unwrap());
    corrupt[root as usize + 8] ^= 0x01;
    let archive = Archive::open(corrupt).unwrap();
    assert_eq!(archive.root_entry().unwrap_err(), "paqfs: adler32 mismatch");
}

#[test]
fn unopened_reads_and_bad_open_modes_are_refused() {
    let (mut client, _) = Client::start(512, false);
    client.version();
    let tag = client.tag();
    match client.call(Msg::Tattach {
        tag,
        fid: 1,
        afid: r9_9p::NOFID,
        uname: b"wanda".to_vec(),
        aname: Vec::new(),
    }) {
        Msg::Rattach { .. } => {}
        other => panic!("attach answered {other:?}"),
    }
    // `empty` is mode 0600 owned by glenda: wanda can walk to it, cannot open
    // it, and must not bypass open via an unopened Tread.
    client.walk(1, 2, &[b"empty"]).unwrap();
    assert_eq!(client.open(2, OREAD).unwrap_err(), "permission denied");
    assert!(client.read(2, 0, 16).is_err(), "unopened fid must not read 0600 file");
    assert!(client.open(2, 0xff).is_err(), "mode 0xff must be refused");
}

#[test]
fn classic_dialect_stays_classic() {
    let (mut client, _) = Client::start(512, false);
    let tag = client.tag();
    match client.call(Msg::Tversion { tag, msize: 128 * 1024, version: b"9P2000".to_vec() }) {
        Msg::Rversion { msize, version, .. } => {
            assert_eq!(msize, 128 * 1024);
            assert_eq!(version, b"9P2000");
        }
        other => panic!("version answered {other:?}"),
    }
    client.attach(1);
    client.walk(1, 2, &[b"hello"]).unwrap();
    client.open(2, OREAD).unwrap();
    assert_eq!(client.read(2, 0, 100).unwrap(), b"hello, paqfs\n");
    let tag = client.tag();
    match client.call(Msg::Tcompound { tag, num_ops: 0, op_stream: Vec::new() }) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"bad fcall type"),
        other => panic!("classic compound answered {other:?}"),
    }
}

struct ExtClient {
    stream: TcpStream,
    tag: u16,
}

impl ExtClient {
    fn start(blocksize: usize, compress: bool) -> ExtClient {
        let image = fixture::build(blocksize, compress);
        let archive = Archive::open(image).unwrap();
        let fs = PaqFs::open(archive).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut fs = fs;
            let _ = r9_9p::serve(&mut stream, &mut fs);
        });
        let mut client = ExtClient { stream: TcpStream::connect(address).unwrap(), tag: 1 };
        client.version();
        client
    }

    fn tag(&mut self) -> u16 {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        tag
    }

    fn version(&mut self) {
        let asked =
            Msg::Tversion { tag: NOTAG, msize: 128 * 1024, version: VERSION_EXTENDED.to_vec() };
        write_message(&mut self.stream, &asked.to_vec().unwrap()).unwrap();
        let bytes = read_message(&mut self.stream, 256 * 1024).unwrap().expect("a version reply");
        let (reply, took) = Msg::decode(&bytes).expect("a classic version reply");
        assert_eq!(took, bytes.len());
        match reply {
            Msg::Rversion { version, .. } => assert_eq!(version, VERSION_EXTENDED),
            other => panic!("version answered {other:?}"),
        }
    }

    fn send(&mut self, message: &Msg) {
        let frame = encode_ext_msg(message, &Exts::default()).expect("an extended frame");
        write_message(&mut self.stream, &frame).unwrap();
    }

    fn recv(&mut self) -> (Msg, Exts) {
        let bytes = read_message(&mut self.stream, 256 * 1024).unwrap().expect("a reply frame");
        let (message, frame) = decode_ext_msg(&bytes).expect("a decoding extended reply");
        (message, frame.exts)
    }

    fn call(&mut self, message: Msg) -> (Msg, Exts) {
        self.send(&message);
        self.recv()
    }

    fn call_with_tag(&mut self, make: impl FnOnce(u16) -> Msg) -> (Msg, Exts) {
        let tag = self.tag();
        self.call(make(tag))
    }

    fn compound(&mut self, ops: &[Msg]) -> Msg {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().expect("a compound op"));
        }
        let tag = self.tag();
        let (reply, _) =
            self.call(Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream });
        reply
    }
}

fn compound_results(reply: Msg) -> Vec<Msg> {
    match reply {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!(status, COMPOUND_OK);
            let mut results = Vec::new();
            let mut rest = result_stream.as_slice();
            while !rest.is_empty() {
                let (message, took) = Msg::decode(rest).expect("a compound result");
                results.push(message);
                rest = &rest[took..];
            }
            assert_eq!(results.len() as u16, num_completed);
            results
        }
        other => panic!("compound answered {other:?}"),
    }
}

#[test]
fn extended_dialect_reports_immutable_and_serves_compound_scripts() {
    let mut client = ExtClient::start(512, false);
    let (reply, exts) = client.call_with_tag(|tag| Msg::Tattach {
        tag,
        fid: 1,
        afid: NOFID,
        uname: b"glenda".to_vec(),
        aname: Vec::new(),
    });
    assert!(matches!(reply, Msg::Rattach { qid, .. } if qid.is_dir()));
    assert_eq!(exts.mask() & r9_9p::tlv::EXT_QID_VOLATILITY, r9_9p::tlv::EXT_QID_VOLATILITY);
    let volatility = exts.qid_volatility.expect("EXT_QID_VOLATILITY on Rattach");
    assert_eq!(volatility.class, VolatilityClass::Immutable.as_byte());
    assert_eq!(volatility.class, 0x20);
    assert_eq!(volatility.lease_gen, 0);

    let (reply, exts) = client.call_with_tag(|tag| Msg::Twalk {
        tag,
        fid: 1,
        newfid: 2,
        wname: vec![b"hello".to_vec()],
    });
    assert!(matches!(reply, Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    assert_eq!(exts.qid_volatility.expect("Rwalk volatility").class, 0x20);

    let (reply, exts) = client.call_with_tag(|tag| Msg::Topen { tag, fid: 2, mode: OREAD });
    assert!(matches!(reply, Msg::Ropen { .. }));
    let volatility = exts.qid_volatility.expect("Ropen volatility");
    assert_eq!((volatility.class, volatility.lease_gen, volatility.granted_mode), (0x20, 0, 1));

    let (reply, _) =
        client.call_with_tag(|tag| Msg::Tread { tag, fid: 2, offset: 0, count: 100 });
    match reply {
        Msg::Rread { data, .. } => assert_eq!(data, b"hello, paqfs\n"),
        other => panic!("read answered {other:?}"),
    }

    let (reply, exts) = client.call_with_tag(|tag| Msg::Twalk {
        tag,
        fid: 1,
        newfid: 3,
        wname: vec![b"sub".to_vec()],
    });
    assert!(matches!(reply, Msg::Rwalk { .. }));
    assert_eq!(exts.qid_volatility.expect("nested Rwalk volatility").class, 0x20);
    let (reply, exts) = client.call_with_tag(|tag| Msg::Twalk {
        tag,
        fid: 3,
        newfid: 4,
        wname: vec![b"deep.txt".to_vec()],
    });
    assert!(matches!(reply, Msg::Rwalk { .. }));
    assert_eq!(exts.qid_volatility.expect("deep Rwalk volatility").class, 0x20);
    let (reply, exts) = client.call_with_tag(|tag| Msg::Topen { tag, fid: 4, mode: OREAD });
    assert!(matches!(reply, Msg::Ropen { .. }));
    assert_eq!(exts.qid_volatility.expect("deep Ropen volatility").class, 0x20);

    // Mutations stay refused in the extended dialect and queue no lease callbacks.
    let (reply, _) = client.call_with_tag(|tag| Msg::Tcreate {
        tag,
        fid: 1,
        name: b"new".to_vec(),
        perm: 0o666,
        mode: OREAD,
    });
    match reply {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"read only file system"),
        other => panic!("create answered {other:?}"),
    }
    let untouched = Stat {
        r#type: 0xffff,
        dev: u32::MAX,
        qid: Qid::new(0xff, u32::MAX, u64::MAX),
        mode: u32::MAX,
        atime: u32::MAX,
        mtime: u32::MAX,
        length: -1,
        name: Vec::new(),
        uid: Vec::new(),
        gid: Vec::new(),
        muid: Vec::new(),
    };
    let (reply, _) = client.call_with_tag(|tag| Msg::Twstat {
        tag,
        fid: 1,
        stat: untouched.to_vec().unwrap(),
    });
    match reply {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"read only file system"),
        other => panic!("wstat answered {other:?}"),
    }
    let (reply, _) = client.call_with_tag(|tag| Msg::Tstat { tag, fid: 1 });
    match reply {
        Msg::Rstat { stat, .. } => assert_eq!(Stat::decode(&stat).unwrap().0.name, b"root"),
        other => panic!("stat answered {other:?}"),
    }

    let results = compound_results(client.compound(&[
        Msg::Twalk { tag: 10, fid: 1, newfid: FID_CURRENT, wname: vec![b"hello".to_vec()] },
        Msg::Tstat { tag: 11, fid: FID_CURRENT },
        Msg::Tclunk { tag: 12, fid: FID_CURRENT },
    ]));
    assert!(matches!(&results[0], Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    match &results[1] {
        Msg::Rstat { stat, .. } => {
            let stat = Stat::decode(stat).unwrap().0;
            assert_eq!((stat.name.as_slice(), stat.length), (&b"hello"[..], 13));
        }
        other => panic!("compound stat result {other:?}"),
    }
    assert!(matches!(results[2], Msg::Rclunk { .. }));

    let results = compound_results(client.compound(&[
        Msg::Twalk { tag: 20, fid: 1, newfid: FID_CURRENT, wname: vec![b"hello".to_vec()] },
        Msg::Topen { tag: 21, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: 22, fid: FID_CURRENT, offset: 0, count: 100 },
        Msg::Tclunk { tag: 23, fid: FID_CURRENT },
    ]));
    assert!(matches!(&results[0], Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    assert!(matches!(&results[1], Msg::Ropen { .. }));
    match &results[2] {
        Msg::Rread { data, .. } => assert_eq!(data, b"hello, paqfs\n"),
        other => panic!("compound read result {other:?}"),
    }
    assert!(matches!(results[3], Msg::Rclunk { .. }));
}
