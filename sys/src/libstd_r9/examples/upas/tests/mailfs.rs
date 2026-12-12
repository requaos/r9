//! Host tests: the `/mail/fs` 9P2000 tree over `mbox` mailboxes.

use std::io::{self, Read, Write};

use r9_9p::{Msg, NOFID, Stat, serve};
use upas::mailfs::MailFs;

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

fn wire(requests: &[Msg]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for request in requests {
        bytes.extend_from_slice(&request.to_vec().expect("request encodes"));
    }
    bytes
}

fn talk(fs: &mut MailFs, requests: &[Msg]) -> Vec<Msg> {
    let mut conn = Duplex { inbox: wire(requests), ..Duplex::default() };
    serve(&mut conn, fs).expect("the conversation ends cleanly");
    let mut replies = Vec::new();
    let mut rest = conn.outbox.as_slice();
    while !rest.is_empty() {
        let (reply, took) = Msg::decode(rest).expect("a whole reply");
        replies.push(reply);
        rest = &rest[took..];
    }
    replies
}

fn version(tag: u16) -> Msg {
    Msg::Tversion { tag, msize: 8216, version: b"9P2000".to_vec() }
}

fn attach(tag: u16, fid: u32) -> Msg {
    Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: Vec::new() }
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn open(tag: u16, fid: u32, mode: u8) -> Msg {
    Msg::Topen { tag, fid, mode }
}

fn read(tag: u16, fid: u32, offset: i64, count: u32) -> Msg {
    Msg::Tread { tag, fid, offset, count }
}

fn write(tag: u16, fid: u32, data: &str) -> Msg {
    Msg::Twrite { tag, fid, offset: 0, data: data.as_bytes().to_vec() }
}

fn rread(reply: &Msg) -> Vec<u8> {
    match reply {
        Msg::Rread { data, .. } => data.clone(),
        other => panic!("expected Rread, got {other:?}"),
    }
}

fn stat_names(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (stat, took) = Stat::decode(rest).expect("a whole stat record");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        rest = &rest[took..];
    }
    names
}

fn read_file(fs: &mut MailFs, path: &[&str]) -> Vec<u8> {
    let replies = talk(
        fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, path),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert!(replies.len() == 5, "{replies:?}");
    rread(&replies[4])
}

// `assert!` with a message requires the macro's own syntax; keep a helper.

fn simple_mbox() -> Vec<u8> {
    let first = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: hello\r\n\
Date: Mon, 2 Jan 2006 15:04:05 -0700\r\n\
Message-ID: <one@example.com>\r\n\
\r\n\
first body\r\n";
    let second = b"From: Carol <carol@example.com>\r\n\
To: dave@example.com\r\n\
Subject: mime message\r\n\
Date: Tue, 3 Jan 2006 10:00:00 +0000\r\n\
Content-Type: multipart/mixed; boundary=outer\r\n\
\r\n\
--outer\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\naGVsbG8gcGFydA==\r\n\
--outer\r\n\
Content-Type: text/html\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n<p>hi=20there</p>\r\n\
--outer--\r\n";
    let mut mbox = Vec::new();
    mbox.extend_from_slice(b"From alice@example.com Mon Jan  2 15:04:05 2006\n");
    mbox.extend_from_slice(first);
    mbox.extend_from_slice(b"From carol@example.com Tue Jan  3 10:00:00 2006\n");
    mbox.extend_from_slice(second);
    mbox
}

#[test]
fn the_mailbox_tree_lists_messages_and_their_files() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            attach(2, 9),
            open(3, 0, r9_9p::OREAD),
            read(4, 0, 0, 8192),
            walk(5, 9, 1, &["mbox"]),
            open(6, 1, r9_9p::OREAD),
            read(7, 1, 0, 8192),
            walk(8, 9, 2, &["mbox", "2"]),
            open(9, 2, r9_9p::OREAD),
            read(10, 2, 0, 8192),
        ],
    );
    assert_eq!(stat_names(&rread(&replies[4])), vec![String::from("mbox")]);
    let mbox_names = stat_names(&rread(&replies[7]));
    assert!(mbox_names.contains(&String::from("ctl")), "{mbox_names:?}");
    assert!(mbox_names.contains(&String::from("1")), "{mbox_names:?}");
    assert!(mbox_names.contains(&String::from("2")), "{mbox_names:?}");
    let message_files = stat_names(&rread(&replies[10]));
    for want in [
        "header",
        "body",
        "raw",
        "rawheader",
        "rawbody",
        "info",
        "subject",
        "from",
        "to",
        "date",
        "unixheader",
        "1",
        "2",
    ] {
        assert!(message_files.contains(&String::from(want)), "{message_files:?}");
    }
}

#[test]
fn message_files_carry_the_parsed_and_raw_message() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    assert_eq!(read_file(&mut fs, &["mbox", "1", "subject"]), b"hello");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "from"]), b"Alice <alice@example.com>");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "to"]), b"Bob <bob@example.com>");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "date"]), b"Mon, 2 Jan 2006 15:04:05 -0700");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "body"]), b"first body\r\n");
    let header = String::from_utf8(read_file(&mut fs, &["mbox", "1", "header"])).unwrap();
    assert!(header.contains("Subject: hello"));
    assert!(header.ends_with("\n\n"), "{header:?}");
    let raw_header = read_file(&mut fs, &["mbox", "1", "rawheader"]);
    assert!(raw_header.starts_with(b"From: Alice"));
    assert!(raw_header.ends_with(b"\r\n\r\n"));
    assert_eq!(read_file(&mut fs, &["mbox", "1", "rawbody"]), b"first body\r\n");
    let raw = read_file(&mut fs, &["mbox", "1", "raw"]);
    assert_eq!(&raw[..7], b"From: A");
    assert!(raw.ends_with(b"first body\r\n"));
    let info = String::from_utf8(read_file(&mut fs, &["mbox", "1", "info"])).unwrap();
    assert!(info.contains("hello"), "{info}");
    let unix = String::from_utf8(read_file(&mut fs, &["mbox", "1", "unixheader"])).unwrap();
    assert!(unix.starts_with("From Alice <alice@example.com>"), "{unix}");
}

#[test]
fn multipart_parts_are_directories_with_decoded_bodies() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    assert_eq!(read_file(&mut fs, &["mbox", "2", "body"]), b"hello part");
    assert_eq!(read_file(&mut fs, &["mbox", "2", "1", "body"]), b"hello part");
    assert_eq!(read_file(&mut fs, &["mbox", "2", "2", "body"]), b"<p>hi there</p>");
    let part_header = String::from_utf8(read_file(&mut fs, &["mbox", "2", "1", "header"])).unwrap();
    assert!(part_header.contains("Content-Type: text/plain"), "{part_header}");
    let part_raw = read_file(&mut fs, &["mbox", "2", "1", "raw"]);
    assert!(part_raw.starts_with(b"Content-Type: text/plain"));
}

#[test]
fn nested_multipart_directories_recurse() {
    let inner = "Content-Type: multipart/alternative; boundary=inner\r\n\r\n\
                 --inner\r\nContent-Type: text/plain\r\n\r\nnested plain\r\n\
                 --inner\r\nContent-Type: text/html\r\n\r\n<b>nested</b>\r\n\
                 --inner--\r\n";
    let mbox = format!(
        "From: a@b\nSubject: nested\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n\
         --outer\r\nContent-Type: multipart/alternative; boundary=inner\r\n\r\n{inner}\r\n\
         --outer--\r\n"
    );
    let mut fs = MailFs::with_mbox(mbox.as_bytes());
    assert_eq!(read_file(&mut fs, &["mbox", "1", "body"]), b"nested plain");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "1", "1", "body"]), b"nested plain");
    assert_eq!(read_file(&mut fs, &["mbox", "1", "1", "2", "body"]), b"<b>nested</b>");
}

#[test]
fn ctl_deletes_closes_opens_and_reports_status() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            read(4, 1, 0, 128),
            write(5, 1, "delete 1\n"),
        ],
    );
    assert_eq!(rread(&replies[4]), b"mbox 2\n".to_vec());
    assert_eq!(fs.mailbox.messages.len(), 1);
    assert_eq!(fs.mailbox.message(0).unwrap().subject().as_deref(), Some("mime message"));

    let dir = std::env::temp_dir();
    let path = dir.join(format!("upas-mbox-{}.txt", std::process::id()));
    std::fs::write(&path, &mbox).unwrap();
    let open_line = format!("close\nopen {}\n", path.display());
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "ctl"]),
            open(3, 1, r9_9p::ORDWR),
            write(4, 1, &open_line),
            write(5, 1, "delete 9\n"),
        ],
    );
    assert!(matches!(replies[4], Msg::Rwrite { .. }));
    assert!(matches!(&replies[5], Msg::Rerror { .. }));
    assert_eq!(fs.mailbox.messages.len(), 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn removing_a_message_directory_drops_it() {
    let mbox = simple_mbox();
    let mut fs = MailFs::with_mbox(&mbox);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "2"]),
            Msg::Tremove { tag: 3, fid: 1 },
            walk(4, 0, 2, &["mbox"]),
            open(5, 2, r9_9p::OREAD),
            read(6, 2, 0, 8192),
        ],
    );
    assert!(matches!(replies[3], Msg::Rremove { .. }));
    assert_eq!(fs.mailbox.messages.len(), 1);
    let names = stat_names(&rread(&replies[6]));
    assert!(!names.contains(&String::from("2")), "{names:?}");
}

#[test]
fn malformed_and_empty_mailboxes_are_safe() {
    let mut fs = MailFs::with_mbox(b"");
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert_eq!(stat_names(&rread(&replies[4])), vec![String::from("ctl")]);

    let mut fs = MailFs::with_mbox(b"From x\nContent-Type: multipart/mixed; boundary=b\n\n--b\n");
    assert!(!fs.mailbox.messages.is_empty());
    let _ = read_file(&mut fs, &["mbox", "1", "body"]);
    let _ = read_file(&mut fs, &["mbox", "1", "header"]);
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox", "1"]),
            open(3, 1, r9_9p::OREAD),
            read(4, 1, 0, 8192),
        ],
    );
    assert!(!stat_names(&rread(&replies[4])).is_empty());
}

#[test]
fn reading_a_directory_of_a_missing_message_is_an_error() {
    let mut fs = MailFs::with_mbox(&simple_mbox());
    let replies = talk(
        &mut fs,
        &[
            version(0),
            attach(1, 0),
            walk(2, 0, 1, &["mbox"]),
            walk(3, 1, 2, &["9"]),
            Msg::Tstat { tag: 4, fid: 0 },
        ],
    );
    assert!(matches!(&replies[3], Msg::Rerror { .. }));
    assert!(matches!(replies[4], Msg::Rstat { .. }));
}
