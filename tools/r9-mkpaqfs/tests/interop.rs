//! Cross-reader interop: an image written here is read by the kernel reader
//! (`port::paqfs`) and the userspace 9P server (`examples/paqfs`) with the
//! same bytes, modes, qids and listings.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{
    BLOCKSIZE, MTIME, Scratch, fixture, host_listing, materialize, scan_blocks, verify_trailer,
};
use paqfs::PaqFs as UserPaqFs;
use paqfs::image::{Archive, Entry};
use port::paqfs::{PaqDir, Paqfs};
use r9_9p::{DMDIR as DMDIR_9P, Fid, Handler, OREAD, OWRITE, Qid, Stat};
use r9_mkpaqfs::writer::{Config, write_archive};

const DMDIR: u32 = 0x8000_0000;

#[derive(Debug, PartialEq, Eq)]
struct Node {
    path: String,
    qid: u32,
    mode: u32,
    mtime: u32,
    length: u32,
    uid: Vec<u8>,
    gid: Vec<u8>,
    data: Vec<u8>,
}

fn config(compress: bool) -> Config {
    let mut config = Config::new("tree");
    config.blocksize = BLOCKSIZE;
    config.compress = compress;
    config.file_mtime = Some(MTIME);
    config.header_time = Some(MTIME);
    config
}

fn image_for(scratch: &Scratch) -> Vec<u8> {
    let mut image = Vec::new();
    write_archive(&scratch.tree(), &config(true), &mut image).unwrap();
    image
}

fn port_read_all(fs: &Paqfs<'_>, entry: &PaqDir) -> Vec<u8> {
    let mut data = vec![0u8; entry.length as usize];
    let n = fs.read_at(entry, 0, &mut data).unwrap();
    assert_eq!(n, data.len());
    data
}

fn check_windows(fs: &Paqfs<'_>, entry: &PaqDir, data: &[u8]) {
    if data.is_empty() {
        let mut empty = [0u8; 1];
        assert_eq!(fs.read_at(entry, 0, &mut empty).unwrap(), 0);
        return;
    }
    let mut one = [0u8; 1];
    assert_eq!(fs.read_at(entry, 0, &mut one).unwrap(), 1);
    assert_eq!(one[0], data[0]);
    let middle = data.len() / 2;
    let mut window = [0u8; 7];
    let want = (data.len() - middle).min(window.len());
    assert_eq!(fs.read_at(entry, middle as u64, &mut window).unwrap(), want);
    assert_eq!(&window[..want], &data[middle..middle + want]);
    let crossing = u64::from(BLOCKSIZE) - 2;
    if data.len() as u64 > crossing + 7 {
        let start = crossing as usize;
        assert_eq!(fs.read_at(entry, crossing, &mut window).unwrap(), 7);
        assert_eq!(&window, &data[start..start + 7]);
    }
    let mut tail = [0u8; 1];
    assert_eq!(fs.read_at(entry, data.len() as u64 - 1, &mut tail).unwrap(), 1);
    assert_eq!(tail[0], *data.last().unwrap());
    assert_eq!(fs.read_at(entry, data.len() as u64, &mut tail).unwrap(), 0);
}

fn port_dump(fs: &Paqfs<'_>, dir: &PaqDir, root: &Path, prefix: &str, nodes: &mut Vec<Node>) {
    let entries = fs.read_dir(dir).unwrap();
    let names: Vec<Vec<u8>> = entries.iter().map(|entry| entry.name.clone()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "directory {prefix:?} is lexicographically ordered");
    assert_eq!(names, host_listing(root, prefix), "listing of {prefix:?}");
    for entry in entries {
        let name = String::from_utf8(entry.name.clone()).unwrap();
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let host = root.join(&rel);
        let metadata = fs::metadata(&host).unwrap();
        assert_eq!(entry.mtime, MTIME, "{rel}: pinned mtime");
        assert_eq!(entry.uid, b"none");
        assert_eq!(entry.gid, b"none");
        assert_eq!(entry.mode & DMDIR != 0, metadata.is_dir(), "{rel}: dir bit");
        assert_eq!(entry.mode & 0o777, metadata.permissions().mode() & 0o777, "{rel}: mode");
        assert!(
            entry.qid < dir.qid,
            "{rel}: qid {} must be assigned after its parent before it ({})",
            entry.qid,
            dir.qid
        );
        let is_dir = metadata.is_dir();
        let data = if is_dir {
            assert_eq!(entry.length, 0, "{rel}: directory length");
            Vec::new()
        } else {
            assert_eq!(entry.length as u64, metadata.len(), "{rel}: length");
            let data = port_read_all(fs, &entry);
            assert_eq!(data, fs::read(&host).unwrap(), "{rel}: content");
            check_windows(fs, &entry, &data);
            data
        };
        nodes.push(Node {
            path: rel.clone(),
            qid: entry.qid,
            mode: entry.mode,
            mtime: entry.mtime,
            length: entry.length,
            uid: entry.uid.clone(),
            gid: entry.gid.clone(),
            data,
        });
        if is_dir {
            port_dump(fs, &entry, root, &rel, nodes);
        }
    }
}

fn ex_dump(archive: &Archive, dir: &Entry, root: &Path, prefix: &str, nodes: &mut Vec<Node>) {
    let entries = archive.read_dir(dir).unwrap();
    let names: Vec<Vec<u8>> = entries.iter().map(|entry| entry.name.clone()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "directory {prefix:?} is lexicographically ordered");
    assert_eq!(names, host_listing(root, prefix), "listing of {prefix:?}");
    for entry in entries {
        let name = String::from_utf8(entry.name.clone()).unwrap();
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let host = root.join(&rel);
        let metadata = fs::metadata(&host).unwrap();
        assert_eq!(entry.mtime, MTIME, "{rel}: pinned mtime");
        assert_eq!(entry.uid, b"none");
        assert_eq!(entry.gid, b"none");
        assert_eq!(entry.mode & DMDIR != 0, metadata.is_dir(), "{rel}: dir bit");
        assert_eq!(entry.mode & 0o777, metadata.permissions().mode() & 0o777, "{rel}: mode");
        assert!(entry.qid < dir.qid, "{rel}: qid postorder");
        let is_dir = metadata.is_dir();
        let data = if is_dir {
            assert_eq!(entry.length, 0);
            Vec::new()
        } else {
            assert_eq!(entry.length as u64, metadata.len());
            let mut data = vec![0u8; entry.length as usize];
            let n = archive.read_at(&entry, 0, &mut data).unwrap();
            assert_eq!(n, data.len());
            assert_eq!(data, fs::read(&host).unwrap(), "{rel}: content");
            data
        };
        nodes.push(Node {
            path: rel.clone(),
            qid: entry.qid,
            mode: entry.mode,
            mtime: entry.mtime,
            length: entry.length,
            uid: entry.uid.clone(),
            gid: entry.gid.clone(),
            data,
        });
        if is_dir {
            ex_dump(archive, &entry, root, &rel, nodes);
        }
    }
}

fn assert_qids(nodes: &[Node], root_qid: u32) {
    assert_eq!(root_qid, nodes.len() as u32 + 1, "the root qid is assigned last");
    let mut qids: BTreeSet<u32> = nodes.iter().map(|node| node.qid).collect();
    assert_eq!(qids.len(), nodes.len(), "every entry has its own qid");
    assert!(qids.insert(root_qid), "the root qid is unique");
    assert_eq!(
        qids.into_iter().collect::<Vec<_>>(),
        (1..=nodes.len() as u32 + 1).collect::<Vec<_>>(),
        "qids are dense from 1"
    );
}

#[test]
fn the_kernel_reader_round_trips_every_byte_and_mode() {
    let scratch = Scratch::new("port");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let image = image_for(&scratch);
    verify_trailer(&image);

    let fs = Paqfs::open_image(&image).unwrap();
    assert_eq!(fs.blocksize(), BLOCKSIZE as usize);
    let root = fs.root_dir().unwrap();
    assert_eq!(root.name, b"tree");
    assert_eq!(root.mode, DMDIR | 0o755);
    assert_eq!(root.mtime, MTIME);
    assert_eq!(root.length, 0);
    assert_eq!(root.uid, b"none");
    assert_eq!(root.gid, b"none");

    let mut nodes = Vec::new();
    port_dump(&fs, &root, &scratch.tree(), "", &mut nodes);
    assert_qids(&nodes, root.qid);
    assert_eq!(nodes.len() as u32, fixture.files.len() as u32 + fixture.dirs.len() as u32);

    // The empty directory is present and lists nothing.
    let proc = fs.walk("proc").unwrap();
    assert_eq!(proc.mode & DMDIR, DMDIR);
    assert!(fs.read_dir(&proc).unwrap().is_empty());
    assert!(fs.walk("nested/typo").is_err());

    // The block chain carries both encodings and lands on the trailer.
    let blocks = scan_blocks(&image);
    assert!(
        blocks.iter().any(|&(kind, encoding)| kind == 1 && encoding == 1),
        "compressible data must be DeflateEnc"
    );
    assert!(
        blocks.iter().any(|&(kind, encoding)| kind == 1 && encoding == 0),
        "incompressible data must stay NoEnc"
    );
}

#[test]
fn the_examples_reader_agrees_with_the_kernel_reader() {
    let scratch = Scratch::new("examples");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let image = image_for(&scratch);
    verify_trailer(&image);

    let archive = Archive::open(image.clone()).unwrap();
    assert!(archive.verify_sha1(), "the 9P server's -v digest");
    assert_eq!(archive.blocksize(), BLOCKSIZE as usize);
    assert_eq!(archive.time(), MTIME);
    assert_eq!(&archive.label()[..4], b"tree");
    assert!(archive.label()[4..].iter().all(|&byte| byte == 0));
    let ex_root = archive.root_entry().unwrap();
    assert_eq!(ex_root.name, b"tree");
    assert_eq!(ex_root.mode, DMDIR | 0o755);
    assert_eq!(ex_root.mtime, MTIME);

    let fs = Paqfs::open_image(&image).unwrap();
    let port_root = fs.root_dir().unwrap();
    assert_eq!(port_root.qid, ex_root.qid);
    assert_eq!(port_root.mode, ex_root.mode);
    assert_eq!(port_root.mtime, ex_root.mtime);
    assert_eq!(port_root.length, ex_root.length);
    assert_eq!(port_root.offset, ex_root.offset);
    assert_eq!(port_root.name, ex_root.name);
    assert_eq!(port_root.uid, ex_root.uid);
    assert_eq!(port_root.gid, ex_root.gid);

    let mut port_nodes = Vec::new();
    port_dump(&fs, &port_root, &scratch.tree(), "", &mut port_nodes);
    let mut ex_nodes = Vec::new();
    ex_dump(&archive, &ex_root, &scratch.tree(), "", &mut ex_nodes);
    assert_eq!(port_nodes, ex_nodes, "both readers see the same tree");
    assert_qids(&port_nodes, port_root.qid);
}

fn user_fid(fs: &mut UserPaqFs, path: &str) -> Fid<u32> {
    let mut fid = Fid::<u32>::new(1);
    fs.attach(&mut fid, b"none", b"").unwrap();
    fid.uid = b"none".to_vec();
    for component in path.split('/').filter(|part| !part.is_empty()) {
        fs.walk1(&mut fid, component.as_bytes()).unwrap();
    }
    fid
}

fn user_read(fs: &mut UserPaqFs, fid: &mut Fid<u32>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let mut buf = vec![0u8; 97];
        let n = fs.read(fid, offset, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        offset += n as i64;
    }
    out
}

#[test]
fn the_userspace_9p_server_serves_the_written_image() {
    let scratch = Scratch::new("9p");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let image = image_for(&scratch);

    let archive = Archive::open(image.clone()).unwrap();
    let root_qid = archive.root_entry().unwrap().qid;
    let mut fs = UserPaqFs::open(Archive::open(image).unwrap()).unwrap();

    let mut root_fid = Fid::<u32>::new(1);
    let qid = fs.attach(&mut root_fid, b"none", b"").unwrap();
    assert_eq!(qid.path, u64::from(root_qid));
    assert_eq!(qid.r#type & Qid::QTDIR, Qid::QTDIR);
    root_fid.uid = b"none".to_vec();
    fs.open(&mut root_fid, OREAD).unwrap();
    let mut records = vec![0u8; 16_384];
    let n = fs.read(&mut root_fid, 0, &mut records).unwrap();
    let mut remaining = &records[..n];
    let mut names = Vec::new();
    while let Some((stat, used)) = Stat::decode(remaining) {
        names.push(stat.name.clone());
        remaining = &remaining[used..];
    }
    assert!(remaining.is_empty());
    assert_eq!(names, host_listing(&scratch.tree(), ""));

    for (rel, content, mode) in &fixture.files {
        let mut fid = user_fid(&mut fs, rel);
        let stat = fs.stat(&fid).unwrap();
        assert_eq!(stat.mode & 0o777, mode & 0o777, "{rel}: stat mode");
        assert_eq!(stat.mode & DMDIR_9P, 0, "{rel}: not a directory");
        assert_eq!(stat.mtime, MTIME, "{rel}: stat mtime");
        assert_eq!(stat.length, content.len() as i64, "{rel}: stat length");
        assert_eq!(stat.name, rel.rsplit('/').next().unwrap().as_bytes(), "{rel}: stat name");
        assert_eq!(stat.uid, b"none");
        assert_eq!(stat.gid, b"none");
        assert!(
            stat.qid.path < u64::from(root_qid),
            "{rel}: qid {} before the root's {root_qid}",
            stat.qid.path
        );
        let opened = fs.open(&mut fid, OREAD);
        let (open_qid, _) = opened.unwrap();
        assert_eq!(open_qid.path, stat.qid.path);
        assert_eq!(user_read(&mut fs, &mut fid), *content, "{rel}: 9P read");
        assert!(fs.open(&mut fid, OWRITE).is_err(), "{rel}: a read-only image must refuse OWRITE");
    }

    let mut proc = user_fid(&mut fs, "proc");
    fs.open(&mut proc, OREAD).unwrap();
    let mut buf = [0u8; 512];
    assert_eq!(fs.read(&mut proc, 0, &mut buf).unwrap(), 0, "empty /proc");
}

#[test]
fn uncompressed_images_stay_readable() {
    let scratch = Scratch::new("noenc");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let mut image = Vec::new();
    write_archive(&scratch.tree(), &config(false), &mut image).unwrap();
    assert!(
        scan_blocks(&image).iter().all(|&(_, encoding)| encoding == 0),
        "-u writes only NoEnc blocks"
    );
    let fs = Paqfs::open_image(&image).unwrap();
    let hello = fs.walk("hello.txt").unwrap();
    assert_eq!(port_read_all(&fs, &hello), fs::read(scratch.tree().join("hello.txt")).unwrap());

    let mut compressed = Vec::new();
    write_archive(&scratch.tree(), &config(true), &mut compressed).unwrap();
    assert!(
        compressed.len() < image.len(),
        "compression must shrink this fixture ({} >= {})",
        compressed.len(),
        image.len()
    );
}

#[test]
fn a_single_file_may_be_the_root() {
    let scratch = Scratch::new("rootfile");
    let path = scratch.path().join("single.txt");
    let content = common::noise(700, 0x42);
    fs::write(&path, &content).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    let mut config = Config::new("single.txt");
    config.blocksize = BLOCKSIZE;
    config.file_mtime = Some(MTIME);
    config.header_time = Some(MTIME);
    let mut image = Vec::new();
    write_archive(&path, &config, &mut image).unwrap();

    let fs = Paqfs::open_image(&image).unwrap();
    let root = fs.root_dir().unwrap();
    assert_eq!(root.name, b"single.txt");
    assert_eq!(root.mode, 0o640);
    assert_eq!(root.length, content.len() as u32);
    assert_eq!(port_read_all(&fs, &root), content);

    let archive = Archive::open(image.clone()).unwrap();
    let root = archive.root_entry().unwrap();
    assert_eq!(root.name, b"single.txt");
    assert_eq!(root.mode, 0o640);
    assert_eq!(root.length, content.len() as u32);

    let mut server = UserPaqFs::open(Archive::open(image).unwrap()).unwrap();
    let mut fid = Fid::<u32>::new(1);
    let root_qid = server.attach(&mut fid, b"none", b"").unwrap();
    assert_eq!(root_qid.r#type & Qid::QTDIR, Qid::QTDIR);
    fid.uid = b"none".to_vec();
    server.walk1(&mut fid, b"single.txt").unwrap();
    server.open(&mut fid, OREAD).unwrap();
    assert_eq!(user_read(&mut server, &mut fid), content);
}

#[test]
fn summary_matches_the_bytes_written() {
    let scratch = Scratch::new("summary");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let mut image = Vec::new();
    let summary = write_archive(&scratch.tree(), &config(true), &mut image).unwrap();
    assert_eq!(summary.bytes, image.len() as u64);
    assert_eq!(summary.blocks, scan_blocks(&image).len() as u64);
    assert_eq!(summary.files, fixture.files.len() as u64);
    assert_eq!(summary.dirs, fixture.dirs.len() as u64 + 1, "the root directory too");
    use sha1::Digest as _;
    let digest: [u8; 20] = sha1::Sha1::digest(&image[..image.len() - 20]).into();
    assert_eq!(summary.sha1, digest);
}

#[test]
fn the_writer_rejects_an_unsupported_blocksize() {
    let scratch = Scratch::new("badblock");
    fs::create_dir_all(scratch.tree()).unwrap();
    let mut config = Config::new("tree");
    config.blocksize = 65_536;
    let mut image = Vec::new();
    let error = write_archive(&scratch.tree(), &config, &mut image).unwrap_err();
    assert!(error.to_string().contains("65536"), "{error}");
}

#[test]
fn the_largest_small_form_blocksize_round_trips() {
    let scratch = Scratch::new("maxblock");
    let tree = scratch.tree();
    fs::create_dir_all(&tree).unwrap();
    let content = common::noise(70_000, 0xF00D);
    fs::write(tree.join("big.bin"), &content).unwrap();
    let mut config = Config::new("tree");
    config.blocksize = 65_535;
    config.file_mtime = Some(MTIME);
    config.header_time = Some(MTIME);
    let mut image = Vec::new();
    write_archive(&tree, &config, &mut image).unwrap();
    assert_eq!(u16::from_be_bytes(image[6..8].try_into().unwrap()), 65_535);
    let fs = Paqfs::open_image(&image).unwrap();
    assert_eq!(fs.blocksize(), 65_535);
    let big = fs.walk("big.bin").unwrap();
    let mut data = vec![0u8; big.length as usize];
    assert_eq!(fs.read_at(&big, 0, &mut data).unwrap(), data.len());
    assert_eq!(data, content);
    verify_trailer(&image);
}
