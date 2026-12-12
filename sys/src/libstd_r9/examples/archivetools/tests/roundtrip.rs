//! Host tests: codec round trips and corruption, tar, the archive 9P
//! servers, and vac through Venti.

use std::io::Write;

use archivetools::{archivefs::Tree, bzip2, cpio, gzip, lzip, lzw, tar, tarsplit, vac, vacfs};
use r9_9p::{Msg, NOFID, Server, Stat};

fn sample(len: usize) -> Vec<u8> {
    let mut state = 0x1234_5678u32;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        out.push((state >> 16) as u8);
    }
    out
}

fn text() -> Vec<u8> {
    b"the quick brown fox jumps over the lazy dog\n".repeat(200)
}

/// Exactly 64 KiB of repetitive text: the codecs must find the repeats.
fn repetitive_64k() -> Vec<u8> {
    let mut data = b"the quick brown fox jumps over the lazy dog\n".repeat(1500);
    data.truncate(64 * 1024);
    data
}

#[test]
fn bzip2_compresses_repetitive_input() {
    let data = repetitive_64k();
    let encoded = bzip2::encode(&data);
    assert_eq!(bzip2::decode(&encoded).unwrap(), data);
    eprintln!("bzip2: {} -> {} bytes", data.len(), encoded.len());
    assert!(encoded.len() * 10 < data.len(), "bzip2: {} -> {} bytes", data.len(), encoded.len());
}

#[test]
fn lzip_compresses_repetitive_input() {
    let data = repetitive_64k();
    let encoded = lzip::encode(&data);
    assert_eq!(lzip::decode(&encoded).unwrap(), data);
    eprintln!("lzip: {} -> {} bytes", data.len(), encoded.len());
    assert!(encoded.len() * 20 < data.len(), "lzip: {} -> {} bytes", data.len(), encoded.len());
}

#[test]
fn gzip_round_trips_and_refuses_a_bad_crc() {
    for data in [Vec::new(), b"a".to_vec(), text(), sample(70_000)] {
        let encoded = gzip::encode(&data, Some(b"name.txt"));
        assert_eq!(gzip::decode(&encoded).unwrap(), data);
        assert_eq!(gzip::member_name(&encoded), Some(b"name.txt".to_vec()));
    }
    let mut encoded = gzip::encode(b"payload", None);
    let crc_at = encoded.len() - 8;
    encoded[crc_at] ^= 0xff;
    assert!(gzip::decode(&encoded).unwrap_err().contains("CRC"));
    let mut bad = gzip::encode(b"payload", None);
    bad[0] = 0;
    assert!(gzip::decode(&bad).unwrap_err().contains("magic"));
}

#[test]
fn gzip_reads_members_back_to_back() {
    let mut stream = gzip::encode(b"one", None);
    stream.extend_from_slice(&gzip::encode(b"two", None));
    assert_eq!(gzip::decode(&stream).unwrap(), b"onetwo");
}

#[test]
fn bzip2_round_trips_and_refuses_a_corrupt_stream() {
    for data in [Vec::new(), b"a".to_vec(), text(), sample(30_000), vec![0u8; 10_000]] {
        let encoded = bzip2::encode(&data);
        assert_eq!(bzip2::decode(&encoded).unwrap(), data);
        assert!(encoded.starts_with(b"BZh"));
    }
    let mut encoded = bzip2::encode(&text());
    encoded[20] ^= 0x01;
    assert!(bzip2::decode(&encoded).is_err());
    assert!(bzip2::decode(b"not bzip2").is_err());
}

#[test]
fn lzip_round_trips_and_refuses_a_bad_member() {
    for data in [Vec::new(), b"a".to_vec(), text(), sample(5_000)] {
        let encoded = lzip::encode(&data);
        assert_eq!(encoded[..4], *b"LZIP");
        assert_eq!(lzip::decode(&encoded).unwrap(), data);
    }
    let mut encoded = lzip::encode(&text());
    let end = encoded.len() - 20;
    encoded[end] ^= 0xff;
    assert!(lzip::decode(&encoded).is_err());
    assert!(lzip::decode(b"LZIP\x01\x14bad").is_err());
}

#[test]
fn compress_round_trips_and_refuses_a_bad_header() {
    for data in [Vec::new(), b"a".to_vec(), text(), sample(100_000)] {
        let encoded = lzw::encode(&data, 16);
        assert_eq!(&encoded[..2], &[0x1f, 0x9d]);
        assert_eq!(lzw::decode(&encoded).unwrap(), data);
    }
    let small = lzw::encode(&text(), 9);
    assert_eq!(lzw::decode(&small).unwrap(), text());
    assert!(lzw::decode(b"\x1f\x9d\x08").is_err());
}

fn entry(path: &str, data: &[u8]) -> tar::Entry {
    tar::Entry {
        path: path.into(),
        mode: 0o644,
        mtime: 1_700_000_000,
        kind: tar::Kind::File,
        data: data.to_vec(),
        ..tar::Entry::default()
    }
}

#[test]
fn tar_packs_lists_and_extracts() {
    let long = format!("{}/{}", "a/".repeat(60), "file.txt");
    let entries = vec![
        tar::Entry {
            path: "dir".into(),
            mode: 0o755,
            kind: tar::Kind::Dir,
            ..tar::Entry::default()
        },
        entry("dir/file.txt", b"hello tar\n"),
        entry(&long, b"long\n"),
    ];
    let volume = tar::pack(&entries);
    let read = tar::entries(&volume).unwrap();
    assert_eq!(read.len(), 3);
    assert_eq!(read[1].data, b"hello tar\n");
    assert_eq!(read[2].path, long);
    assert_eq!(read[2].data, b"long\n");
    let pieces = tarsplit::split(&volume, 2048, "part.").unwrap();
    let joined: usize = pieces.iter().map(|(_, volume)| tar::entries(volume).unwrap().len()).sum();
    assert_eq!(joined, 3);
    assert!(pieces.iter().all(|(_, volume)| volume.len() <= 2048));
}

#[test]
fn zip_and_cpio_parse_a_member() {
    let name = b"hello.txt";
    let body = b"hello zip\n";
    let crc = archivetools::crc32::crc32(body);
    let mut local = Vec::new();
    local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    local.extend_from_slice(&20u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&crc.to_le_bytes());
    local.extend_from_slice(&(body.len() as u32).to_le_bytes());
    local.extend_from_slice(&(body.len() as u32).to_le_bytes());
    local.extend_from_slice(&(name.len() as u16).to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(name);
    local.extend_from_slice(body);
    let central_at = local.len();
    local.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    local.extend_from_slice(&20u16.to_le_bytes());
    local.extend_from_slice(&20u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&crc.to_le_bytes());
    local.extend_from_slice(&(body.len() as u32).to_le_bytes());
    local.extend_from_slice(&(body.len() as u32).to_le_bytes());
    local.extend_from_slice(&(name.len() as u16).to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u32.to_le_bytes());
    local.extend_from_slice(&0u32.to_le_bytes());
    local.extend_from_slice(name);
    let central_len = local.len() - central_at;
    local.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    local.extend_from_slice(&1u16.to_le_bytes());
    local.extend_from_slice(&1u16.to_le_bytes());
    local.extend_from_slice(&(central_len as u32).to_le_bytes());
    local.extend_from_slice(&(central_at as u32).to_le_bytes());
    local.extend_from_slice(&0u16.to_le_bytes());
    let zip_entries = archivetools::zip::entries(&local).unwrap();
    assert_eq!(zip_entries[0].path, "hello.txt");
    assert_eq!(zip_entries[0].data, body);
    let mut zfs = Session::new(archivetools::TreeFs::new(
        Tree::from_entries(&zip_entries),
        "zipfs",
    ));
    let replies = zfs.talk(&[attach(0, 1), walk(2, 0, 1, &["hello.txt"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut zfs, 1), body);

    let mut newc = Vec::new();
    let field = |value: usize| format!("{value:08x}");
    let fields = [1, 0o100644, 0, 0, 1, 0, body.len(), 0, 0, 0, 0, name.len() + 1, 0];
    newc.extend_from_slice(b"070701");
    for value in fields {
        newc.extend_from_slice(field(value).as_bytes());
    }
    newc.extend_from_slice(name);
    newc.push(0);
    while newc.len() % 4 != 0 {
        newc.push(0);
    }
    newc.extend_from_slice(body);
    while newc.len() % 4 != 0 {
        newc.push(0);
    }
    newc.extend_from_slice(b"070701");
    for value in [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 11, 0] {
        newc.extend_from_slice(field(value).as_bytes());
    }
    newc.extend_from_slice(b"TRAILER!!!\0");
    while newc.len() % 4 != 0 {
        newc.push(0);
    }
    let cpio_entries = cpio::entries(&newc).unwrap();
    assert_eq!(cpio_entries[0].path, "hello.txt");
    assert_eq!(cpio_entries[0].data, body);
    let mut cfs = Session::new(archivetools::TreeFs::new(
        Tree::from_entries(&cpio_entries),
        "cpiofs",
    ));
    let replies = cfs.talk(&[attach(0, 1), walk(2, 0, 1, &["hello.txt"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut cfs, 1), body);
}

/// One conversation: the server's fids and the handler beside them.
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
    assert!(matches!(opened[0], Msg::Ropen { .. }), "open failed: {opened:?}");
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let reply = session.talk(&[Msg::Tread { tag: 2, fid, offset, count: 8192 }]);
        let data = match &reply[0] {
            Msg::Rread { data, .. } => data.clone(),
            other => panic!("expected Rread, got {other:?}"),
        };
        if data.is_empty() {
            break;
        }
        out.extend_from_slice(&data);
        offset += data.len() as i64;
        if data.len() < 8192 {
            break;
        }
    }
    out
}

#[test]
fn tarfs_serves_a_walk_and_a_read() {
    let volume = tar::pack(&[
        entry("dir/file.txt", b"hello tarfs\n"),
        tar::Entry {
            path: "empty".into(),
            mode: 0o755,
            kind: tar::Kind::Dir,
            ..tar::Entry::default()
        },
    ]);
    let entries = tar::entries(&volume).unwrap();
    let mut fs = Session::new(archivetools::TreeFs::new(Tree::from_entries(&entries), "tarfs"));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["dir"]), walk(3, 1, 2, &["file.txt"])]);
    assert!(matches!(replies[0], Msg::Rattach { .. }));
    assert!(matches!(replies[1], Msg::Rwalk { .. }));
    assert!(matches!(replies[2], Msg::Rwalk { .. }));
    let data = read_all(&mut fs, 2);
    assert_eq!(data, b"hello tarfs\n");
    let stat = fs.talk(&[Msg::Tstat { tag: 4, fid: 2 }]);
    match &stat[0] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = Stat::decode(stat).unwrap();
            assert_eq!(record.name, b"file.txt");
        }
        other => panic!("expected Rstat, got {other:?}"),
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "archivetools-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[test]
fn vac_packs_to_a_score_and_vacfs_serves_it() {
    let root = scratch("vacfs");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("hello.txt"), b"hello vac\n").unwrap();
    std::fs::write(root.join("sub/deep.bin"), sample(20_000)).unwrap();

    let mut store = vac::MemStore::new();
    let score = vac::pack(&root, &mut store).unwrap();
    assert!(!store.is_empty());
    let mut fs = Session::new(vacfs::VacFs::new(Box::new(store.clone()), score));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["hello.txt"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }));
    assert_eq!(read_all(&mut fs, 1), b"hello vac\n");

    let out = scratch("unvac");
    vac::unpack(&store, &score, &out).unwrap();
    assert_eq!(std::fs::read(out.join("hello.txt")).unwrap(), b"hello vac\n");
    assert_eq!(std::fs::read(out.join("sub/deep.bin")).unwrap(), sample(20_000));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn vac_through_venti_reopens_and_serves() {
    use venti::blockdev::MemDevice;

    let root = scratch("venti");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.txt"), b"through venti\n").unwrap();
    std::fs::write(root.join("b.bin"), sample(30_000)).unwrap();

    let mut dev = MemDevice::new(64 * 1024 * 1024);
    venti::format::format(&mut dev).unwrap();
    let mut blocks = vac::VentiBlocks::open(dev, 64 * 1024 * 1024).unwrap();
    let score = vac::pack(&root, &mut blocks).unwrap();
    let dev = blocks.into_device();
    let snapshot = venti::blockdev::MemDevice::from_bytes(dev.bytes());

    let blocks = vac::VentiBlocks::open(snapshot, 64 * 1024 * 1024).unwrap();
    let mut fs = Session::new(vacfs::VacFs::new(Box::new(blocks), score));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["a.txt"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }));
    assert_eq!(read_all(&mut fs, 1), b"through venti\n");
    let out = scratch("venti-out");
    let blocks = vac::VentiBlocks::open(venti::blockdev::MemDevice::from_bytes(dev.bytes()), 64 * 1024 * 1024).unwrap();
    vac::unpack(&blocks, &score, &out).unwrap();
    assert_eq!(std::fs::read(out.join("b.bin")).unwrap(), sample(30_000));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn the_cli_dispatches_and_lists() {
    let mut stdin = std::io::empty();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = archivetools::run("gzip", &[], &mut stdin, &mut out, &mut err);
    assert_eq!(code, 0);
    let mut restored = Vec::new();
    let mut stdin = out.as_slice();
    let code = archivetools::run("gunzip", &[], &mut stdin, &mut restored, &mut err);
    assert_eq!(code, 0);
    assert!(restored.is_empty());

    let mut stdin = std::io::empty();
    let mut out = Vec::new();
    out.write_all(b"").ok();
    let code = archivetools::run("nosuch", &[], &mut stdin, &mut out, &mut err);
    assert_eq!(code, 1);
}

fn v6_image() -> Vec<u8> {
    let mut image = vec![0u8; 512 * 8];
    // superblock: isize=4, fsize=8
    image[512..514].copy_from_slice(&4u16.to_le_bytes());
    image[514..516].copy_from_slice(&8u16.to_le_bytes());
    let mut inode = |at: usize, mode: u16, size: u16, block: u16| {
        image[at..at + 2].copy_from_slice(&mode.to_le_bytes());
        image[at + 2] = 1;
        image[at + 4] = 0;
        image[at + 5..at + 7].copy_from_slice(&size.to_le_bytes());
        image[at + 8..at + 10].copy_from_slice(&block.to_le_bytes());
    };
    // inode 1 (root, block 3), inode 2 (HELLO, block 4)
    inode(2 * 512, 0o140755, 48, 3);
    inode(2 * 512 + 32, 0o100644, 5, 4);
    let dir = 3 * 512;
    for (i, (ino, name)) in [(1u16, &b"."[..]), (1, &b".."[..]), (2, &b"HELLO"[..])]
        .into_iter()
        .enumerate()
    {
        let at = dir + i * 16;
        image[at..at + 2].copy_from_slice(&ino.to_le_bytes());
        image[at + 2..at + 2 + name.len()].copy_from_slice(name);
    }
    image[4 * 512..4 * 512 + 5].copy_from_slice(b"hello");
    image
}

#[test]
fn v6fs_reads_a_classic_image() {
    let entries = archivetools::oldfs::entries(archivetools::oldfs::Format::V6, &v6_image()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "HELLO");
    assert_eq!(entries[0].data, b"hello");
    let mut fs = Session::new(archivetools::TreeFs::new(Tree::from_entries(&entries), "v6fs"));
    let replies = fs.talk(&[attach(0, 1), walk(2, 0, 1, &["HELLO"])]);
    assert!(matches!(replies[1], Msg::Rwalk { .. }), "{replies:?}");
    assert_eq!(read_all(&mut fs, 1), b"hello");
}

fn v10_image() -> Vec<u8> {
    let mut image = vec![0u8; 4096 * 8];
    let inode = |image: &mut Vec<u8>, at: usize, flags: u16, size: u32, block: u32| {
        image[at..at + 2].copy_from_slice(&flags.to_le_bytes());
        image[at + 2..at + 4].copy_from_slice(&1u16.to_le_bytes());
        image[at + 8..at + 12].copy_from_slice(&size.to_le_bytes());
        for byte in 0..3 {
            image[at + 12 + byte] = ((block >> (8 * byte)) & 0xff) as u8;
        }
    };
    inode(&mut image, 2 * 4096 + 64, 0o040755, 48, 3);
    inode(&mut image, 2 * 4096 + 128, 0o100644, 5, 4);
    let dir = 3 * 4096;
    for (i, (ino, name)) in [(2u16, &b"."[..]), (2, &b".."[..]), (3, &b"HELLO"[..])]
        .into_iter()
        .enumerate()
    {
        let at = dir + i * 16;
        image[at..at + 2].copy_from_slice(&ino.to_le_bytes());
        image[at + 2..at + 2 + name.len()].copy_from_slice(name);
    }
    image[4 * 4096..4 * 4096 + 5].copy_from_slice(b"hello");
    image
}

#[test]
fn v10fs_reads_a_4k_image() {
    let entries = archivetools::oldfs::entries(archivetools::oldfs::Format::V10, &v10_image()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "HELLO");
    assert_eq!(entries[0].data, b"hello");
}
