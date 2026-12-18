//! The tree through the wire: one TCP connection, `r9_9p::serve` on the
//! server end and the protocol's own messages on the client's.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::thread;

use r9_9p::{
    DMDIR, DMEXCL, Msg, ORCLOSE, ORDWR, OREAD, OWRITE, Qid, Stat, Type, read_message, write_message,
};
use ramfs::RamFs;

// std's r9 `fs` builds its wstat records with this file (H24, H20.8).
mod vec {
    pub use std::vec::Vec;
}

#[path = "../../../overlay/files/std/src/sys/fs/r9/nulldir.rs"]
mod nulldir;

fn wstat_record(name: &[u8], mode: Option<u32>) -> Option<Vec<u8>> {
    nulldir::Nulldir { name, mode, ..Default::default() }.record()
}

fn times_record(atime: Option<u32>, mtime: Option<u32>) -> Vec<u8> {
    nulldir::Nulldir { atime, mtime, ..Default::default() }.record().unwrap()
}

struct Client {
    stream: TcpStream,
    tag: u16,
    msize: u32,
}

impl Client {
    fn connect() -> Client {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut fs = RamFs::new();
            let _ = r9_9p::serve(&mut stream, &mut fs);
        });
        Client { stream: TcpStream::connect(address).unwrap(), tag: 1, msize: 16 * 1024 + 24 }
    }

    fn call(&mut self, message: Msg) -> Msg {
        let bytes = message.to_vec().expect("a message the wire can say");
        write_message(&mut self.stream, &bytes).unwrap();
        self.stream.flush().unwrap();
        let bytes = read_message(&mut self.stream, 256 * 1024).unwrap().expect("a reply");
        let (reply, took) = Msg::decode(&bytes).expect("a reply that decodes");
        assert_eq!(took, bytes.len());
        reply
    }

    fn tag(&mut self) -> u16 {
        let tag = self.tag;
        self.tag = self.tag.wrapping_add(1);
        tag
    }

    fn version(&mut self, msize: u32) {
        let tag = self.tag();
        match self.call(Msg::Tversion { tag, msize, version: b"9P2000".to_vec() }) {
            Msg::Rversion { msize: answered, version, .. } => {
                assert_eq!(version, b"9P2000");
                assert_eq!(answered, msize);
                self.msize = msize;
            }
            other => panic!("version answered {other:?}"),
        }
    }

    fn attach(&mut self, fid: u32, user: &[u8]) -> Qid {
        let tag = self.tag();
        match self.call(Msg::Tattach {
            tag,
            fid,
            afid: r9_9p::NOFID,
            uname: user.to_vec(),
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
            wname: names.iter().map(|name| name.to_vec()).collect(),
        }) {
            Msg::Rwalk { wqid, .. } => Ok(wqid),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("walk answered {other:?}"),
        }
    }

    fn create(&mut self, fid: u32, name: &[u8], perm: u32, mode: u8) -> Result<Qid, String> {
        let tag = self.tag();
        match self.call(Msg::Tcreate { tag, fid, name: name.to_vec(), perm, mode }) {
            Msg::Rcreate { qid, .. } => Ok(qid),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("create answered {other:?}"),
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

    fn write(&mut self, fid: u32, offset: i64, data: &[u8]) -> Result<u32, String> {
        let tag = self.tag();
        match self.call(Msg::Twrite { tag, fid, offset, data: data.to_vec() }) {
            Msg::Rwrite { count, .. } => Ok(count),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("write answered {other:?}"),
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

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        match self.call(Msg::Tclunk { tag, fid }) {
            Msg::Rclunk { .. } => {}
            other => panic!("clunk answered {other:?}"),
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
}

fn setup() -> Client {
    let mut client = Client::connect();
    client.version(128 * 1024);
    Client { msize: client.msize, ..client }
}

#[test]
fn attach_makes_the_root_and_the_donor_lists_it() {
    let mut client = setup();
    let qid = client.attach(1, b"glenda");
    assert!(qid.is_dir());
    let stat = client.stat(1).unwrap();
    assert_eq!(stat.name, b".");
    assert_eq!(stat.mode, DMDIR | 0o775);
    assert_eq!(stat.uid, b"glenda");
    let tag = client.tag();
    match client.call(Msg::Tauth { tag, afid: 9, uname: b"glenda".to_vec(), aname: Vec::new() }) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"ramfs: authentication not required"),
        other => panic!("auth answered {other:?}"),
    }
}

#[test]
fn create_write_read_and_directory_listing() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"f", 0o666, ORDWR).unwrap();
    assert_eq!(client.write(1, 0, b"hello").unwrap(), 5);
    assert_eq!(client.write(1, 5, b" world").unwrap(), 6);
    assert_eq!(client.read(1, 0, 100).unwrap(), b"hello world");
    assert_eq!(client.read(1, 100, 100).unwrap(), b"");
    let stat = client.stat(1).unwrap();
    assert_eq!((stat.name.as_slice(), stat.length), (b"f".as_slice(), 11));
    client.remove(1).unwrap();

    client.attach(1, b"glenda");
    client.create(1, b"one", 0o666, OREAD).unwrap();
    client.clunk(1);
    client.attach(1, b"glenda");
    client.create(1, b"two", 0o666, OREAD).unwrap();
    client.clunk(1);
    client.attach(1, b"glenda");
    client.create(1, b"d", DMDIR | 0o777, OREAD).unwrap();
    client.clunk(1);
    client.attach(2, b"glenda");
    client.open(2, OREAD).unwrap();
    let mut listing = Vec::new();
    let mut offset = 0i64;
    loop {
        let chunk = client.read(2, offset, 1000).unwrap();
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as i64;
        listing.extend_from_slice(&chunk);
    }
    let mut names = Vec::new();
    let mut at = 0;
    while at < listing.len() {
        let (stat, took) = Stat::decode(&listing[at..]).unwrap();
        assert!(r9_9p::stat_check(&listing[at..at + took]));
        names.push(stat.name);
        at += took;
    }
    assert_eq!(names, vec![b"one".to_vec(), b"two".to_vec(), b"d".to_vec()]);
}

#[test]
fn a_short_directory_read_stops_on_a_record_boundary() {
    let mut client = setup();
    client.attach(1, b"glenda");
    for name in [b"aa".as_slice(), b"bb", b"cc"] {
        client.create(1, name, 0o666, OREAD).unwrap();
        client.clunk(1);
        client.attach(1, b"glenda");
    }
    client.open(1, OREAD).unwrap();
    let first = client.read(1, 0, 70).unwrap();
    assert!(!first.is_empty());
    assert!(r9_9p::stat_check(&first));
    let second = client.read(1, first.len() as i64, 70).unwrap();
    let mut all = first;
    all.extend_from_slice(&second);
    let (_, first_size) = Stat::decode(&all).unwrap();
    let (second_stat, second_size) = Stat::decode(&all[first_size..]).unwrap();
    assert_eq!(second_stat.name, b"bb");
    assert_eq!(first_size + second_size, all.len());
}

#[test]
fn walk_names_can_go_past_two_thousand_characters_and_to_pathmax() {
    let mut client = setup();
    client.attach(1, b"glenda");
    let mut made = 0;
    let mut length = 1;
    let mut anchor = 1;
    let mut next = 2;
    while length < 2300 {
        let child = next;
        next += 1;
        client.walk(anchor, child, &[]).unwrap();
        client.create(child, b"d-0123456789", DMDIR | 0o777, OREAD).unwrap();
        client.clunk(child);
        let below = next;
        next += 1;
        client.walk(anchor, below, &[b"d-0123456789"]).unwrap();
        client.clunk(anchor);
        anchor = below;
        made += 1;
        length += b"d-0123456789".len() + 1;
    }
    let leaf = next;
    next += 1;
    client.walk(anchor, leaf, &[]).unwrap();
    client.create(leaf, b"leaf", 0o666, ORDWR).unwrap();
    client.write(leaf, 0, b"deep").unwrap();
    client.clunk(leaf);

    // Walk the chain from the root, one component at a time.
    let pather = next;
    next += 1;
    client.attach(pather, b"glenda");
    for _ in 0..made {
        client.walk(pather, pather, &[b"d-0123456789"]).unwrap();
    }
    let qids = client.walk(pather, pather, &[b"leaf"]).unwrap();
    assert_eq!(qids.len(), 1);
    client.open(pather, OREAD).unwrap();
    assert_eq!(client.read(pather, 0, 10).unwrap(), b"deep");

    // A whole PATHMAX element, under a version that can carry it.
    let name = vec![b'x'; ramfs::PATHMAX];
    let root = next;
    next += 1;
    let named = next;
    client.attach(root, b"glenda");
    client.walk(root, named, &[]).unwrap();
    client.create(named, &name, 0o666, OREAD).unwrap();
    client.clunk(named);
    let found = next;
    client.walk(root, found, &[&name]).unwrap();
    client.remove(found).unwrap();
    // One byte past PATHMAX is not a name.
    let too_long = vec![b'x'; ramfs::PATHMAX + 1];
    let refused = next + 1;
    client.attach(refused, b"glenda");
    assert_eq!(client.create(refused, &too_long, 0o666, OREAD).unwrap_err(), "illegal name");
}

#[test]
fn append_exclusive_and_orclose_are_the_donors() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"log", 0o666 | r9_9p::DMAPPEND, ORDWR).unwrap();
    client.write(1, 99, b"one").unwrap();
    client.write(1, 0, b"two").unwrap();
    assert_eq!(client.read(1, 0, 10).unwrap(), b"onetwo");
    client.clunk(1);
    client.attach(1, b"glenda");
    client.create(1, b"x", 0o666 | DMEXCL, OREAD).unwrap();
    client.attach(2, b"glenda");
    assert_eq!(client.walk(2, 2, &[b"x"]).unwrap().len(), 1);
    assert_eq!(client.open(2, OREAD).unwrap_err(), "exclusive use file already open");
    client.clunk(1);
    client.attach(3, b"glenda");
    client.walk(3, 3, &[b"x"]).unwrap();
    client.open(3, OREAD).unwrap();
    client.clunk(3);

    client.attach(4, b"glenda");
    client.create(4, b"gone", 0o666, OREAD | ORCLOSE).unwrap();
    client.clunk(4);
    client.attach(5, b"glenda");
    assert_eq!(client.walk(5, 5, &[b"gone"]).unwrap_err(), "file does not exist");
}

#[test]
fn truncation_and_wstat_rename_mode_mtime_and_length() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"f", 0o666, ORDWR).unwrap();
    client.write(1, 0, b"abcdef").unwrap();
    let untouched = |name: &[u8]| Stat {
        r#type: 0xffff,
        dev: u32::MAX,
        qid: Qid::new(0xff, u32::MAX, u64::MAX),
        mode: u32::MAX,
        atime: u32::MAX,
        mtime: u32::MAX,
        length: -1,
        name: name.to_vec(),
        uid: Vec::new(),
        gid: Vec::new(),
        muid: Vec::new(),
    };
    let mut change = untouched(b"renamed");
    change.mode = 0o600;
    change.mtime = 42;
    change.length = 2;
    let tag = client.tag();
    let record = change.to_vec().unwrap();
    match client.call(Msg::Twstat { tag, fid: 1, stat: record }) {
        Msg::Rwstat { .. } => {}
        other => panic!("wstat answered {other:?}"),
    }
    let stat = client.stat(1).unwrap();
    assert_eq!(stat.name, b"renamed");
    assert_eq!(stat.mode, 0o600);
    assert_eq!(stat.mtime, 42);
    assert_eq!(stat.length, 2);
    assert_eq!(client.read(1, 0, 10).unwrap(), b"ab");
    client.clunk(1);

    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"t", 0o666, OWRITE).unwrap();
    client.write(1, 0, b"long").unwrap();
    client.clunk(1);
    client.attach(1, b"glenda");
    client.walk(1, 1, &[b"t"]).unwrap();
    client.open(1, OREAD | r9_9p::OTRUNC).unwrap();
    assert_eq!(client.stat(1).unwrap().length, 0);
}

#[test]
fn remove_stat_and_permissions_speak_the_donor_words() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"d", DMDIR | 0o777, OREAD).unwrap();
    client.clunk(1);
    client.attach(1, b"glenda");
    client.walk(1, 1, &[b"d"]).unwrap();
    assert_eq!(client.remove(1).unwrap(), ());
    client.attach(2, b"glenda");
    assert_eq!(client.walk(2, 2, &[b"d"]).unwrap_err(), "file does not exist");

    client.attach(3, b"wanda");
    assert_eq!(client.create(3, b"nope", 0o666, OREAD).unwrap_err(), "permission denied");
    // The root's children are glenda's: wanda can read but not write.
    assert_eq!(client.walk(3, 3, &[b"missing"]).unwrap_err(), "file does not exist");
}

#[test]
fn a_walk_past_a_missing_name_is_an_error_and_a_partial_walk_answers_its_qids() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"a", DMDIR | 0o777, OREAD).unwrap();
    client.clunk(1);
    client.attach(1, b"glenda");
    let qids = client.walk(1, 2, &[b"a", b"missing"]).unwrap();
    assert_eq!(qids.len(), 1);
    assert_eq!(qids[0].r#type & Qid::QTDIR, Qid::QTDIR);
    let tag = client.tag();
    match client.call(Msg::Tremove { tag, fid: 2 }) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"unknown fid"),
        other => panic!("remove of a dropped walk fid answered {other:?}"),
    }
    // A partial walk is a success with the qids it walked.
    assert_eq!(client.walk(1, 3, &[b"a", b"missing"]).unwrap().len(), 1);
    assert_eq!(Type::Twalk.number(), 110);
}

#[test]
fn unopened_reads_bad_open_modes_dir_create_modes_and_oversized_wstat_are_refused() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"secret", 0o600 | DMEXCL, OWRITE).unwrap();
    client.write(1, 0, b"top-secret").unwrap();
    client.clunk(1);

    // Unopened walked fid cannot bypass permission or DMEXCL checks via Tread.
    client.attach(2, b"wanda");
    client.walk(2, 3, &[b"secret"]).unwrap();
    assert!(client.read(3, 0, 16).is_err(), "unopened fid must not read 0600 file");
    client.clunk(3);

    // Invalid open mode 0xff must not succeed and leave omode == -1.
    client.attach(4, b"glenda");
    client.walk(4, 5, &[b"secret"]).unwrap();
    assert!(client.open(5, 0xff).is_err(), "mode 0xff must be refused");
    client.clunk(5);

    // Creating a directory with write/ORCLOSE mode must be refused, and
    // opening an execute-only directory for reading must check read perm.
    client.walk(4, 6, &[]).unwrap();
    assert_eq!(
        client.create(6, b"bad_dir", DMDIR | 0o777, OREAD | ORCLOSE).unwrap_err(),
        "permission denied"
    );
    assert_eq!(
        client.create(6, b"bad_dir2", DMDIR | 0o777, OWRITE).unwrap_err(),
        "permission denied"
    );
    client.create(6, b"search_only", DMDIR | 0o711, OREAD).unwrap();
    client.clunk(6);
    client.walk(2, 7, &[b"search_only"]).unwrap();
    assert_eq!(client.open(7, OREAD).unwrap_err(), "permission denied");
    client.clunk(7);

    // wstat cannot set length on a directory or grow a file past MAX_FILE.
    let nulldir_with_len = |length: i64| {
        Stat {
            r#type: 0xffff,
            dev: u32::MAX,
            qid: Qid::new(0xff, u32::MAX, u64::MAX),
            mode: u32::MAX,
            atime: u32::MAX,
            mtime: u32::MAX,
            length,
            ..Stat::default()
        }
        .to_vec()
        .unwrap()
    };
    client.walk(4, 8, &[b"search_only"]).unwrap();
    let tag = client.tag();
    match client.call(Msg::Twstat { tag, fid: 8, stat: nulldir_with_len(16) }) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"permission denied"),
        other => panic!("directory length wstat answered {other:?}"),
    }
    client.clunk(8);

    client.walk(4, 9, &[b"secret"]).unwrap();
    for bad_len in [(ramfs::fs::MAX_FILE + 1) as i64, i64::MAX] {
        let tag = client.tag();
        match client.call(Msg::Twstat { tag, fid: 9, stat: nulldir_with_len(bad_len) }) {
            Msg::Rerror { ename, .. } => assert_eq!(ename, b"write too big"),
            other => panic!("oversized wstat {bad_len} answered {other:?}"),
        }
    }
    client.clunk(9);
}

impl Client {
    fn wstat(&mut self, fid: u32, stat: Vec<u8>) -> Result<(), String> {
        let tag = self.tag();
        match self.call(Msg::Twstat { tag, fid, stat }) {
            Msg::Rwstat { .. } => Ok(()),
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => panic!("wstat answered {other:?}"),
        }
    }
}

#[test]
fn std_rename_and_set_permissions_records_are_taken_and_a_resent_stat_is_not() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"old", 0o664, ORDWR).unwrap();
    client.write(1, 0, b"data").unwrap();
    let before = client.stat(1).unwrap();

    // The pre-H24 rename: the file's own record, the name changed.
    let mut resent = before.clone();
    resent.name = b"new".to_vec();
    assert_eq!(
        client.wstat(1, resent.to_vec().unwrap()).unwrap_err(),
        "wstat -- attempt to change type"
    );
    assert_eq!(client.stat(1).unwrap().name, b"old");

    client.wstat(1, wstat_record(b"new", None).unwrap()).unwrap();
    let after = client.stat(1).unwrap();
    assert_eq!(after.name, b"new");
    assert_eq!((after.mode, after.length, after.qid), (before.mode, before.length, before.qid));
    assert_eq!((after.uid, after.gid), (before.uid, before.gid));
    client.attach(2, b"glenda");
    assert_eq!(client.walk(2, 3, &[b"old"]).unwrap_err(), "file does not exist");
    assert_eq!(client.walk(2, 3, &[b"new"]).unwrap().len(), 1);

    client.wstat(1, wstat_record(b"", Some(0o600 | DMEXCL)).unwrap()).unwrap();
    let chmod = client.stat(1).unwrap();
    assert_eq!((chmod.name.as_slice(), chmod.mode), (&b"new"[..], 0o600 | DMEXCL));
    assert_eq!(client.read(1, 0, 10).unwrap(), b"data");

    // Renaming onto a name that is there is refused: std callers see EEXIST.
    client.attach(4, b"glenda");
    client.create(4, b"taken", 0o664, OREAD).unwrap();
    assert_eq!(client.wstat(1, wstat_record(b"taken", None).unwrap()).unwrap_err(), "file exists");

    // A directory's mode record keeps DMDIR, as set_perm sends it.
    client.attach(5, b"glenda");
    client.create(5, b"d", DMDIR | 0o775, OREAD).unwrap();
    client.wstat(5, wstat_record(b"", Some(DMDIR | 0o700)).unwrap()).unwrap();
    assert_eq!(client.stat(5).unwrap().mode, DMDIR | 0o700);
    assert_eq!(
        client.wstat(5, wstat_record(b"", Some(0o700)).unwrap()).unwrap_err(),
        "wstat -- attempt to change DMDIR bit"
    );
}

#[test]
fn the_std_wstat_record_is_the_donors_nulldir() {
    let null = Stat {
        r#type: 0xffff,
        dev: u32::MAX,
        qid: Qid::new(0xff, u32::MAX, u64::MAX),
        mode: u32::MAX,
        atime: u32::MAX,
        mtime: u32::MAX,
        length: -1,
        name: b"renamed".to_vec(),
        uid: Vec::new(),
        gid: Vec::new(),
        muid: Vec::new(),
    };
    assert_eq!(wstat_record(b"renamed", None).unwrap(), null.to_vec().unwrap());
    let chmod = Stat { mode: 0o644, name: Vec::new(), ..null };
    assert_eq!(wstat_record(b"", Some(0o644)).unwrap(), chmod.to_vec().unwrap());
}

#[test]
fn the_std_times_record_is_the_donors_nulldir_with_the_times() {
    let null = Stat {
        r#type: 0xffff,
        dev: u32::MAX,
        qid: Qid::new(0xff, u32::MAX, u64::MAX),
        mode: u32::MAX,
        atime: u32::MAX,
        mtime: 1_000_000,
        length: -1,
        name: Vec::new(),
        uid: Vec::new(),
        gid: Vec::new(),
        muid: Vec::new(),
    };
    assert_eq!(times_record(None, Some(1_000_000)), null.to_vec().unwrap());
    let both = Stat { atime: 7, ..null };
    assert_eq!(times_record(Some(7), Some(1_000_000)), both.to_vec().unwrap());
}

#[test]
fn std_set_times_records_set_the_mtime_and_leave_the_rest() {
    let mut client = setup();
    client.attach(1, b"glenda");
    client.create(1, b"f", 0o640 | DMEXCL, ORDWR).unwrap();
    client.write(1, 0, b"data").unwrap();
    let before = client.stat(1).unwrap();

    // touch -t 1000000 f; mtime f
    client.wstat(1, times_record(None, Some(1_000_000))).unwrap();
    let after = client.stat(1).unwrap();
    assert_eq!(after.mtime, 1_000_000);
    assert_eq!((after.name, after.mode, after.length), (before.name, before.mode, before.length));
    assert_eq!(client.read(1, 0, 10).unwrap(), b"data");

    // A directory takes an mtime too (touch dir).
    client.attach(2, b"glenda");
    client.create(2, b"d", DMDIR | 0o775, OREAD).unwrap();
    client.wstat(2, times_record(None, Some(42))).unwrap();
    assert_eq!(client.stat(2).unwrap().mtime, 42);

    // ramfs, like the donor's, keeps no atime from a wstat but takes the record.
    client.wstat(1, times_record(Some(5), Some(6))).unwrap();
    assert_eq!(client.stat(1).unwrap().mtime, 6);

    // An mtime is the owner's to change.
    client.attach(3, b"other");
    client.walk(3, 4, &[b"f"]).unwrap();
    assert!(client.wstat(4, times_record(None, Some(9))).is_err());
    assert_eq!(client.stat(1).unwrap().mtime, 6);
}
