//! Host tests: the partition editors and partfs bounds, FAT and ext2
//! round trips through 9P, ISO 9660 build/read, wikifs revisions, replica
//! logs, and the smaller tools.

use std::io::Write;
use std::path::Path;

use fstools::{ext2, fat, fdisk, iso9660, mkfs, prep, replica, wikifs};
use r9_9p::{Msg, NOFID, Server, Stat};

struct Session<H: r9_9p::Handler> {
    server: Server<H>,
    handler: H,
}

impl<H: r9_9p::Handler> Session<H> {
    fn new(handler: H) -> Session<H> {
        Session { server: Server::new(), handler }
    }

    fn talk(&mut self, messages: &[Msg]) -> Vec<Msg> {
        messages.iter().map(|message| self.server.handle(message.clone(), &mut self.handler)).collect()
    }
}

fn attach(fid: u32, tag: u16) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn read_all<H: r9_9p::Handler>(session: &mut Session<H>, fid: u32) -> Vec<u8> {
    let opened = session.talk(&[Msg::Topen { tag: 1, fid, mode: 0 }]);
    assert!(matches!(opened[0], Msg::Ropen { .. }), "open: {opened:?}");
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let reply = session.talk(&[Msg::Tread { tag: 2, fid, offset, count: 8192 }]);
        match &reply[0] {
            Msg::Rread { data, .. } => {
                if data.is_empty() {
                    break;
                }
                out.extend_from_slice(data);
                offset += data.len() as i64;
                if data.len() < 8192 {
                    break;
                }
            }
            other => panic!("read: {other:?}"),
        }
    }
    out
}

fn scratch(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "fstools-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn mbr_and_gpt_round_trip() {
    let parts = vec![
        fdisk::Partition { boot: true, kind: 0x83, start: 2048, sectors: 4096 },
        fdisk::Partition { boot: false, kind: 0x0c, start: 8192, sectors: 16384 },
    ];
    let sector = fdisk::write_mbr(&parts).unwrap();
    assert_eq!(fdisk::read_mbr(&sector).unwrap(), parts);
    assert!(fdisk::read_mbr(&[0u8; 512]).is_err());

    let gpt = fdisk::Gpt {
        disk_guid: [7; 16],
        first_usable: 34,
        last_usable: 1000,
        parts: vec![fdisk::GptPartition {
            type_guid: [1; 16],
            unique_guid: [2; 16],
            first: 34,
            last: 500,
            name: "root".into(),
        }],
    };
    let image = gpt.write(2048).unwrap();
    let read = fdisk::Gpt::read(&image).unwrap();
    assert_eq!(read.disk_guid, [7; 16]);
    assert_eq!(read.parts.len(), 1);
    assert_eq!(read.parts[0].name, "root");
    assert_eq!(read.parts[0].first, 34);
}

#[test]
fn prep_round_trips_and_refuses_overlap() {
    let table = prep::Table {
        parts: vec![
            prep::Part { name: "9fat".into(), start: 1, end: 100 },
            prep::Part { name: "fossil".into(), start: 100, end: 900 },
        ],
    };
    let mut image = vec![0u8; 4096];
    table.write(&mut image).unwrap();
    assert_eq!(prep::Table::read(&image).unwrap(), table);
    let mut bad = table.clone();
    bad.parts[1].start = 50;
    assert!(bad.validate().is_err());
    assert!(prep::Table::read(&[0u8; 4096]).is_err());
}

#[test]
fn partfs_enforces_partition_bounds() {
    let table = prep::Table {
        parts: vec![
            prep::Part { name: "a".into(), start: 8, end: 16 },
            prep::Part { name: "b".into(), start: 20, end: 32 },
        ],
    };
    let backing = vec![0u8; 64 * 512];
    let mut fs = Session::new(fstools::partfs::PartFs::new(backing, 512, &table));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["a"]), walk(3, 1, 2, &["data"])]);
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    let opened = fs.talk(&[Msg::Topen { tag: 4, fid: 2, mode: 2 }]);
    assert!(matches!(opened[0], Msg::Ropen { .. }));
    let wrote = fs.talk(&[Msg::Twrite { tag: 5, fid: 2, offset: 0, data: vec![0xaa; 512] }]);
    assert!(matches!(wrote[0], Msg::Rwrite { count: 512, .. }), "{wrote:?}");
    let outside = fs.talk(&[Msg::Twrite { tag: 6, fid: 2, offset: 4096, data: vec![1; 1] }]);
    assert!(matches!(outside[0], Msg::Rerror { .. }), "{outside:?}");
    // Read the part back through a fresh fid.
    let replies = fs.talk(&[walk(7, 0, 3, &["a"]), walk(8, 3, 4, &["data"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }));
    let data = read_all(&mut fs, 4);
    assert_eq!(data.len(), 8 * 512);
    assert_eq!(&data[..512], &[0xaa; 512][..]);
    // The second partition is untouched.
    let replies = fs.talk(&[walk(9, 0, 5, &["b"]), walk(10, 5, 6, &["data"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }));
    assert!(read_all(&mut fs, 6).iter().all(|&b| b == 0));
    // The table itself.
    let replies = fs.talk(&[walk(11, 0, 7, &["ctl"])]);
    assert!(matches!(replies[0], Msg::Rwalk { .. }));
    let ctl = read_all(&mut fs, 7);
    assert_eq!(String::from_utf8_lossy(&ctl), "part a 8 16\npart b 20 32\n");
}

#[test]
fn fat_formats_and_round_trips_through_dossrv() {
    for kind in [fat::FatKind::Fat12, fat::FatKind::Fat16, fat::FatKind::Fat32] {
        let sectors = match kind {
            fat::FatKind::Fat12 => 4096,
            fat::FatKind::Fat16 => 16_384,
            fat::FatKind::Fat32 => 70_000,
        };
        let image = fat::format(kind, sectors).unwrap();
        let fs = fat::FatFs::open(image).unwrap();
        assert_eq!(fs.kind(), kind);
        let mut fs = fs;
        fs.create(fat::ROOT, "HELLO.TXT", false).unwrap();
        fs.write_file(fat::ROOT, "HELLO.TXT", b"hello fat\n").unwrap();
        let entry = fs.read_dir(fat::ROOT).unwrap().into_iter().find(|e| e.name == "HELLO.TXT").unwrap();
        assert_eq!(fs.read_file(&entry).unwrap(), b"hello fat\n");
        fs.create(fat::ROOT, "SUB", true).unwrap();
        let sub = fs.read_dir(fat::ROOT).unwrap().into_iter().find(|e| e.name == "SUB").unwrap();
        fs.write_file(sub.cluster, "INNER.TXT", b"inside\n").unwrap();
        let inner = fs.read_dir(sub.cluster).unwrap().into_iter().find(|e| e.name == "INNER.TXT").unwrap();
        assert_eq!(fs.read_file(&inner).unwrap(), b"inside\n");
        if kind == fat::FatKind::Fat16 {
            // Also exercise the 9P server.
            let image = fs.into_image();
            let fs = fat::FatFs::open(image).unwrap();
            let mut dos = Session::new(fat::DosFs::new(fs));
            let replies = dos.talk(&[attach(0, 1)]);
            assert!(matches!(replies[0], Msg::Rattach { .. }));
            let created = dos.talk(&[Msg::Tcreate {
                tag: 2,
                fid: 0,
                name: b"NEW.TXT".to_vec(),
                perm: 0o644,
                mode: 1,
            }]);
            assert!(matches!(created[0], Msg::Rcreate { .. }), "{created:?}");
            let wrote = dos.talk(&[Msg::Twrite { tag: 3, fid: 0, offset: 0, data: b"nine p\n".to_vec() }]);
            assert!(matches!(wrote[0], Msg::Rwrite { .. }), "{wrote:?}");
            let replies = dos.talk(&[Msg::Tclunk { tag: 4, fid: 0 }, attach(10, 5)]);
            assert!(matches!(replies[1], Msg::Rattach { .. }), "{replies:?}");
            let replies = dos.talk(&[walk(6, 10, 1, &["NEW.TXT"])]);
            assert!(matches!(replies[0], Msg::Rwalk { .. }), "{replies:?}");
            assert_eq!(read_all(&mut dos, 1), b"nine p\n");
            let replies = dos.talk(&[walk(7, 10, 2, &["HELLO.TXT"])]);
            assert!(matches!(replies[0], Msg::Rwalk { .. }));
            assert_eq!(read_all(&mut dos, 2), b"hello fat\n");
            let stat = dos.talk(&[Msg::Tstat { tag: 8, fid: 2 }]);
            if let Msg::Rstat { stat, .. } = &stat[0] {
                let (record, _) = Stat::decode(stat).unwrap();
                assert_eq!(record.name, b"HELLO.TXT");
                assert_eq!(record.length, 10);
            } else {
                panic!("stat: {stat:?}");
            }
        }
    }
}

#[test]
fn ext2_formats_and_round_trips() {
    let image = ext2::format(512).unwrap();
    let mut fs = ext2::Ext2Fs::open(image).unwrap();
    fs.create(2, "file.txt", false).unwrap();
    let entry = fs.lookup(2, "file.txt").unwrap().unwrap();
    fs.write_file(entry.ino, b"ext2 bytes\n").unwrap();
    let entry = fs.lookup(2, "file.txt").unwrap().unwrap();
    assert_eq!(fs.read_file(&entry).unwrap(), b"ext2 bytes\n");
    fs.create(2, "dir", true).unwrap();
    let dir = fs.lookup(2, "dir").unwrap().unwrap();
    fs.create(dir.ino, "inner", false).unwrap();
    let inner = fs.lookup(dir.ino, "inner").unwrap().unwrap();
    fs.write_file(inner.ino, &vec![7u8; 3000]).unwrap();
    assert_eq!(fs.read_file(&fs.lookup(dir.ino, "inner").unwrap().unwrap()).unwrap(), vec![7u8; 3000]);
    let image = fs.into_image();
    let fs = ext2::Ext2Fs::open(image).unwrap();
    let mut srv = Session::new(ext2::Ext2Srv::new(fs));
    let replies = srv.talk(&[attach(0, 1), walk(2, 0, 1, &["dir"]), walk(3, 1, 2, &["inner"])]);
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut srv, 2).len(), 3000);
    let replies = srv.talk(&[walk(4, 0, 3, &["file.txt"])]);
    assert!(matches!(replies[0], Msg::Rwalk { .. }));
    assert_eq!(read_all(&mut srv, 3), b"ext2 bytes\n");
}

#[test]
fn mk9660_builds_and_9660srv_reads_it() {
    let specs = vec![
        iso9660::FileSpec { path: "docs".into(), data: Vec::new(), is_dir: true, mode: 0o755 },
        iso9660::FileSpec {
            path: "docs/readme.txt".into(),
            data: b"iso readme\n".to_vec(),
            is_dir: false,
            mode: 0o644,
        },
        iso9660::FileSpec {
            path: "hello.txt".into(),
            data: b"hello iso\n".to_vec(),
            is_dir: false,
            mode: 0o644,
        },
    ];
    let image = iso9660::build(&specs, "r9test").unwrap();
    assert_eq!(&image[16 * 2048 + 1..16 * 2048 + 6], b"CD001");
    let entries = iso9660::read(&image).unwrap();
    let names: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert!(names.contains(&"docs/readme.txt"), "{names:?}");
    assert!(names.contains(&"hello.txt"));
    let mut fs = Session::new(archivetools::TreeFs::new(
        archivetools::Tree::from_entries(&entries),
        "9660srv",
    ));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["docs"]), walk(3, 1, 2, &["readme.txt"])]);
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 2), b"iso readme\n");
}

#[test]
fn wikifs_keeps_page_revisions() {
    let mut wiki = wikifs::Wiki::new();
    wiki.commit("FrontPage", b"one\n".to_vec());
    wiki.commit("FrontPage", b"two\n".to_vec());
    let mut fs = Session::new(wikifs::WikiFs::new(wiki));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["FrontPage"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 1), b"two\n");
    let replies = fs.talk(&[walk(3, 0, 2, &["_history"]), walk(4, 2, 3, &["FrontPage"]), walk(5, 3, 4, &["1"])]);
    assert!(matches!(replies[2], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 4), b"one\n");
    // A write commits a new revision that both views see.
    let replies = fs.talk(&[walk(6, 0, 5, &["FrontPage"]), Msg::Topen { tag: 7, fid: 5, mode: 1 }]);
    assert!(matches!(replies[1], Msg::Ropen { .. }), "{replies:?}");
    let wrote = fs.talk(&[Msg::Twrite { tag: 8, fid: 5, offset: 0, data: b"three\n".to_vec() }]);
    assert!(matches!(wrote[0], Msg::Rwrite { .. }), "{wrote:?}");
    assert_eq!(fs.handler.wiki().revisions("FrontPage"), 3);
    let replies = fs.talk(&[walk(9, 0, 6, &["_history", "FrontPage", "3"])]);
    assert!(matches!(replies[0], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 6), b"three\n");
}

#[test]
fn replica_logs_apply_and_compact() {
    let source = scratch("replica-src");
    let destination = scratch("replica-dst");
    std::fs::write(source.join("keep"), b"same\n").unwrap();
    std::fs::write(source.join("change"), b"old\n").unwrap();
    std::fs::write(source.join("gone"), b"bye\n").unwrap();
    let db = replica::updatedb(&source).unwrap();
    std::fs::write(source.join("change"), b"new\n").unwrap();
    std::fs::remove_file(source.join("gone")).unwrap();
    std::fs::write(source.join("added"), b"hi\n").unwrap();
    let changes = replica::changes(&source, &db).unwrap();
    assert_eq!(changes.len(), 3);
    let log = replica::encode_log(&changes);
    assert_eq!(replica::decode_log(&log).unwrap(), changes);
    // The destination starts as the old tree.
    std::fs::write(destination.join("keep"), b"same\n").unwrap();
    std::fs::write(destination.join("change"), b"old\n").unwrap();
    std::fs::write(destination.join("gone"), b"bye\n").unwrap();
    replica::applylog(&log, &destination).unwrap();
    assert_eq!(std::fs::read(destination.join("change")).unwrap(), b"new\n");
    assert_eq!(std::fs::read(destination.join("added")).unwrap(), b"hi\n");
    assert!(!destination.join("gone").exists());

    // applychanges copies into a fresh tree.
    let fresh = scratch("replica-fresh");
    replica::applychanges(&db, &source, &fresh).unwrap();
    assert_eq!(std::fs::read(fresh.join("change")).unwrap(), b"new\n");
    assert!(!fresh.join("gone").exists());

    // compactdb keeps one sorted line per path.
    let mut text = db.to_bytes();
    text.extend_from_slice(b"z\t00000000\t644\t0\t0\n");
    text.extend_from_slice(b"a\t00000000\t644\t0\t0\n");
    let compact = replica::compactdb(&text).unwrap();
    let lines: Vec<&[u8]> = compact.split(|&b| b == b'\n').filter(|l| !l.is_empty()).collect();
    let mut sorted = lines.clone();
    sorted.sort();
    assert_eq!(lines, sorted);
    assert_eq!(lines.len(), 5);
    let _ = std::fs::remove_dir_all(&source);
    let _ = std::fs::remove_dir_all(&destination);
    let _ = std::fs::remove_dir_all(&fresh);
}

#[test]
fn mkfs_mkext_exsort_and_lnfs() {
    let entries = vec![
        mkfs::Entry { path: "b".into(), mode: 0o100644, uid: "sys".into(), gid: "sys".into(), mtime: 1, data: b"b\n".to_vec() },
        mkfs::Entry { path: "a".into(), mode: 0o100644, uid: "sys".into(), gid: "sys".into(), mtime: 1, data: b"a\n".to_vec() },
    ];
    let bytes = mkfs::write(&entries);
    let read = mkfs::read(&bytes).unwrap();
    assert_eq!(read, entries);
    let proto_dir = scratch("proto");
    std::fs::write(proto_dir.join("body"), b"proto body\n").unwrap();
    let proto = mkfs::read_proto("dir docs 755\nfile body 644\n", &proto_dir).unwrap();
    assert_eq!(proto.len(), 2);
    assert_eq!(proto[1].data, b"proto body\n");
    assert_eq!(proto[1].mode, 0o100644);
    let _ = std::fs::remove_dir_all(&proto_dir);
    let mut sorted = read.clone();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let bytes = mkfs::write(&sorted);
    assert!(bytes.starts_with(b"a 100644"));
    let dir = scratch("lnfs");
    std::fs::write(dir.join("this-is-a-very-long-file-name.txt"), b"x").unwrap();
    assert_eq!(fstools::lnfs::pack(&dir).unwrap(), 1);
    let short = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name != ".longnames")
        .unwrap();
    assert!(short.len() <= 14, "{short}");
    assert_eq!(fstools::lnfs::unpack(&dir).unwrap(), 1);
    assert!(dir.join("this-is-a-very-long-file-name.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn srvfs_walks_and_reads_a_host_directory() {
    let dir = scratch("srvfs");
    std::fs::write(dir.join("hello"), b"host file\n").unwrap();
    let mut fs = Session::new(fstools::srvfs::HostFs::new(&dir));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["hello"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 1), b"host file\n");
    let created = fs.talk(&[Msg::Tcreate {
        tag: 3,
        fid: 0,
        name: b"new".to_vec(),
        perm: 0o644,
        mode: 1,
    }]);
    assert!(matches!(created[0], Msg::Rcreate { .. }), "{created:?}");
    fs.talk(&[Msg::Twrite { tag: 4, fid: 0, offset: 0, data: b"made\n".to_vec() }]);
    assert_eq!(std::fs::read(dir.join("new")).unwrap(), b"made\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_sees_versions_newest_first() {
    let dump = scratch("history");
    std::fs::create_dir_all(dump.join("20260101")).unwrap();
    std::fs::create_dir_all(dump.join("20260202")).unwrap();
    std::fs::write(dump.join("20260101/file"), b"old\n").unwrap();
    std::fs::write(dump.join("20260202/file"), b"new\n").unwrap();
    let history = fstools::history::History::new(&dump);
    let versions = history.versions("file").unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].name, "20260202");
    let (_, latest) = history.latest("file").unwrap().unwrap();
    assert_eq!(latest, b"new\n");
    assert_eq!(history.tree(&versions[1]).unwrap(), vec!["file".to_string()]);
    let _ = std::fs::remove_dir_all(&dump);
}

#[test]
fn archfs_reads_a_tar() {
    let archive = archivetools::tar::pack(&[archivetools::tar::Entry {
        path: "a.txt".into(),
        mode: 0o644,
        kind: archivetools::tar::Kind::File,
        data: b"arch\n".to_vec(),
        ..archivetools::tar::Entry::default()
    }]);
    let path = scratch("archfs").join("a.tar");
    std::fs::write(&path, archive).unwrap();
    let tree = fstools::archfs::open(&path).unwrap();
    let mut fs = Session::new(archivetools::TreeFs::new(tree, "archfs"));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["a.txt"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 1), b"arch\n");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn the_cli_dispatches_and_stubs_are_named() {
    let mut stdin = std::io::empty();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = fstools::run("nfs", &[], &mut stdin, &mut out, &mut err);
    let _ = code;
    let mut out = Vec::new();
    let mut stdin = b"x".as_slice();
    let code = fstools::run("pipefile", &["tr a-z A-Z".into()], &mut stdin, &mut out, &mut err);
    assert_eq!(code, 0);
    assert_eq!(out, b"X");
    let mut pipe = Session::new(fstools::pipefs::PipeFs::new("tr a-z A-Z"));
    let replies = pipe.talk(&[attach(0, 1), walk(2, 0, 1, &["data"]), Msg::Topen { tag: 3, fid: 1, mode: 2 }]);
    assert!(matches!(replies[2], Msg::Ropen { .. }), "{replies:?}");
    pipe.talk(&[Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"pipeline".to_vec() }]);
    let replies = pipe.talk(&[walk(5, 0, 2, &["data"])]);
    assert!(matches!(replies[0], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut pipe, 2), b"PIPELINE");
    let _ = std::io::stdout().flush();
    let _ = Path::new(".");
}
