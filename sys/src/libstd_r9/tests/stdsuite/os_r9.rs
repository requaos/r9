//! `std::os::fd` (plan 09-19) and r9's own `std::os::r9`: the descriptor,
//! the name space, the fork and the wait — what the kernel promises
//! userland beyond Plan 9's files, through the std's surface.  A fact of
//! the kernel the std keeps as it has it is pinned here with its reason.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::r9::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::r9::note::{self, Action};
use std::os::r9::{self, MountFlags, Rfork};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::support;

/// The standard streams are the kernel's descriptors 0, 1 and 2, and
/// their locks answer the same numbers.
#[test]
fn the_standard_streams_are_the_kernel_s_descriptors_0_1_and_2() {
    assert_eq!(io::stdin().as_raw_fd(), 0);
    assert_eq!(io::stdout().as_raw_fd(), 1);
    assert_eq!(io::stderr().as_raw_fd(), 2);
    assert_eq!(io::stdin().lock().as_raw_fd(), 0);
    assert_eq!(io::stdout().lock().as_raw_fd(), 1);
    assert_eq!(io::stderr().lock().as_raw_fd(), 2);
}

/// An `OwnedFd` closes its descriptor at its drop, and the kernel's next
/// open takes the lowest number that is free.
#[test]
fn an_owned_fd_closes_its_descriptor_and_the_next_open_takes_its_number() {
    let scratch = support::scratch("owned");
    let file = scratch.join("f");
    fs::write(&file, b"1").unwrap();
    let owned: OwnedFd = fs::File::open(&file).unwrap().into();
    let number = owned.as_raw_fd();
    drop(owned);
    let again = fs::File::open(&file).unwrap();
    println!("a descriptor closed was {number}; the next open took {}", again.as_raw_fd());
    assert_eq!(again.as_raw_fd(), number, "the lowest free descriptor was not taken");
}

/// A fact of the kernel, pinned as it has it (`port/src/dat.rs`,
/// `Chan::dup`): a dup is a value copy of the channel — the copy begins
/// where the original stood, and the two offsets part after it, where
/// Plan 9 keeps the one.
#[test]
fn a_dup_is_a_value_copy_of_the_channel_and_the_two_offsets_part() {
    let scratch = support::scratch("dup");
    let file = scratch.join("six");
    fs::write(&file, b"abcdef").unwrap();
    let mut first = fs::File::open(&file).unwrap();
    let mut two = [0u8; 2];
    first.read_exact(&mut two).unwrap();
    assert_eq!(&two, b"ab");
    let mut copy = first.try_clone().unwrap();
    assert_ne!(first.as_raw_fd(), copy.as_raw_fd(), "a dup is a descriptor of its own");
    copy.read_exact(&mut two).unwrap();
    assert_eq!(&two, b"cd", "the copy did not begin where the original stood");
    first.read_exact(&mut two).unwrap();
    assert_eq!(&two, b"cd", "the original's offset did not stay its own");
}

/// `OwnedFd::try_clone` is a `dup`, and a file made of the copy writes
/// through to the same file.
#[test]
fn an_owned_fd_try_clones_by_dup_and_the_copy_writes_to_the_file() {
    let scratch = support::scratch("clone");
    let file = scratch.join("f");
    let owned: OwnedFd =
        OpenOptions::new().write(true).create(true).truncate(true).open(&file).unwrap().into();
    let copy = owned.try_clone().unwrap();
    assert_ne!(owned.as_raw_fd(), copy.as_raw_fd());
    let mut through = fs::File::from(copy);
    through.write_all(b"through the copy").unwrap();
    drop(through);
    drop(owned);
    assert_eq!(fs::read(&file).unwrap(), b"through the copy");
}

/// A file's mode is asked through `OpenOptionsExt` and read back through
/// `PermissionsExt` (the file server keeps what it keeps of the bits).
#[test]
fn a_file_s_mode_is_asked_through_open_options_and_read_back() {
    let scratch = support::scratch("mode");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(scratch.join("own"))
        .unwrap();
    let asked = file.metadata().unwrap().permissions().mode();
    assert_eq!(asked & 0o777, 0o600, "a file asked 0600 has mode {asked:o}");
}

/// `MetadataExt` answers the stat(5) record's fixed fields from one
/// `Metadata` — the device, the qid, the mode word, the times and the
/// length — and `/dev/cons`'s record as its server writes it: the type
/// word 0 and the muid its uid ("glenda").
#[test]
fn metadata_ext_answers_the_record_s_fixed_fields() {
    let cons = fs::metadata("/dev/cons").unwrap();
    assert_eq!(cons.type_(), 0, "the device's type word");
    assert_eq!(cons.muid(), cons.uid(), "the device's muid is its uid");
    assert_ne!(cons.dev(), 0, "the device's number");
    assert!(!cons.uid().is_empty() && !cons.gid().is_empty(), "the device's owners");
    let staged = fs::metadata("/lib/namespace").unwrap();
    assert!(staged.length() > 0, "a staged file of no bytes");
    assert_eq!(staged.mode() & 0o777, 0o644, "the manifest's mode, as the record has it");
    assert_ne!(staged.qid().path, 0, "a staged file of no qid path");
    // The root tree's own device number is 0 (`port/src/dat.rs`:
    // DEV_ROOT); what the record says is the device the file shares with
    // its directory.
    assert_eq!(staged.dev(), fs::metadata("/lib").unwrap().dev(), "a staged file's device");
    assert!(
        !staged.uid().is_empty() && !staged.gid().is_empty() && !staged.muid().is_empty(),
        "a staged file's owners"
    );
}

/// A file made in the gate's ramfs answers its own record: the length it
/// was written, the mode it was created with, both times past zero, the
/// qid path its server gave it, its owners — and the device its server
/// said, the same one twice.
#[test]
fn metadata_ext_answers_a_ramfs_file_s_record() {
    let scratch = support::scratch("metadata");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(scratch.join("five"))
        .unwrap();
    (&file).write_all(b"12345").unwrap();
    drop(file);
    assert_eq!(fs::read(scratch.join("five")).unwrap(), b"12345");
    let meta = fs::metadata(scratch.join("five")).unwrap();
    assert_eq!(meta.length(), 5, "the file's bytes");
    assert_eq!(meta.mode() & 0o777, 0o600, "the mode asked of the create");
    assert!(meta.atime() > 0 && meta.mtime() > 0, "the file's times: {}/{})", meta.atime(), meta.mtime());
    assert_ne!(meta.qid().path, 0, "the server's qid path");
    assert!(
        !meta.uid().is_empty() && !meta.gid().is_empty() && !meta.muid().is_empty(),
        "the file's owners"
    );
    let again = fs::metadata(scratch.join("five")).unwrap();
    assert_eq!(meta.dev(), again.dev(), "the device the server said, twice");
    println!("a ramfs file's dev is {}", meta.dev());
}

/// A directory entry answers its record's owners with no second stat: the
/// name comes from the listing's own record, and its metadata — owners
/// included — from that same record.
#[test]
fn a_directory_entry_answers_its_name_and_its_owners_in_one_pass() {
    let mut found = None;
    for entry in fs::read_dir("/lib").unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == "namespace" {
            found = Some(entry);
            break;
        }
    }
    let entry = found.expect("/lib's namespace entry");
    let meta = entry.metadata().unwrap();
    assert!(meta.length() > 0, "the entry's record of no bytes");
    assert!(
        !meta.uid().is_empty() && !meta.gid().is_empty() && !meta.muid().is_empty(),
        "the entry's owners"
    );
    assert_eq!(meta.mode() & 0o777, 0o644);
}

/// A stat(5) record as a file server writes it: the fixed part, then the
/// name, the uid, the gid and the muid, each `len[2]` and its bytes.  The
/// muid's length is the caller's claim, whatever the record holds after
/// its length — so a record can be built that is not one.
fn stat_record(name: &[u8], uid: &[u8], gid: &[u8], muid_hold: &[u8], muid_claim: u16) -> Vec<u8> {
    let mut tail = Vec::new();
    for (bytes, len) in [
        (name, name.len() as u16),
        (uid, uid.len() as u16),
        (gid, gid.len() as u16),
        (muid_hold, muid_claim),
    ] {
        tail.extend_from_slice(&len.to_le_bytes());
        tail.extend_from_slice(bytes);
    }
    let mut record = vec![0u8; 41];
    record[..2].copy_from_slice(&((39 + tail.len()) as u16).to_le_bytes());
    record[21..25].copy_from_slice(&0o666u32.to_le_bytes());
    record.extend_from_slice(&tail);
    record
}

/// A 9P conversation that answers every stat with `record` as it stands:
/// version (the client's offer, "9P2000"), attach, walk (no qid for a
/// clone), open, clunk — and the stat the test is about.
fn stat_with_a_hand_built_record(conn: &mut fs::File, record: Vec<u8>) {
    fn frame(out: &mut Vec<u8>, kind: u8, tag: [u8; 2], body: &[u8]) {
        let size = (7 + body.len()) as u32;
        out.extend_from_slice(&size.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&tag);
        out.extend_from_slice(body);
    }
    fn string(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    // A directory's qid (`QTDIR`), so the mount point and the tree agree.
    const QID: [u8; 13] = [0x80, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    loop {
        let mut size = [0u8; 4];
        if conn.read_exact(&mut size).is_err() {
            return;
        }
        let size = u32::from_le_bytes(size) as usize;
        if size < 7 {
            return;
        }
        let mut message = vec![0u8; size - 4];
        if conn.read_exact(&mut message).is_err() {
            return;
        }
        let (kind, tag) = (message[0], [message[1], message[2]]);
        let body = &message[3..];
        let mut reply = Vec::new();
        match kind {
            100 => {
                // Tversion: the client's msize and version, answered as they are.
                let mut answer = body[..4].to_vec();
                string(&mut answer, b"9P2000");
                frame(&mut reply, 101, tag, &answer);
            }
            104 => frame(&mut reply, 105, tag, &QID),
            110 => {
                // Twalk: nwname at the body's ninth byte, its qid a clone has none.
                let names = u16::from_le_bytes([body[8], body[9]]);
                let mut answer = Vec::new();
                if names > 0 {
                    answer.extend_from_slice(&1u16.to_le_bytes());
                    answer.extend_from_slice(&QID);
                } else {
                    answer.extend_from_slice(&0u16.to_le_bytes());
                }
                frame(&mut reply, 111, tag, &answer);
            }
            112 => {
                let mut answer = QID.to_vec();
                answer.extend_from_slice(&0u32.to_le_bytes());
                frame(&mut reply, 113, tag, &answer);
            }
            124 => {
                let mut answer = (record.len() as u16).to_le_bytes().to_vec();
                answer.extend_from_slice(&record);
                frame(&mut reply, 125, tag, &answer);
            }
            120 => frame(&mut reply, 121, tag, &[]),
            _ => {
                let mut answer = Vec::new();
                string(&mut answer, b"the test's server answers no such message");
                frame(&mut reply, 107, tag, &answer);
            }
        }
        if conn.write_all(&reply).is_err() {
            return;
        }
    }
}

/// A stat of `point` through a server that answers `record`: the error the
/// std made of it.
fn stat_through(point: &std::path::Path, record: Vec<u8>) -> io::Error {
    let (server_end, speaker) = io::pipe().unwrap();
    let mut conn = fs::File::from(OwnedFd::from(server_end));
    let name = format!("stdsuite-badstat-{}", std::process::id());
    let service = r9::post_service(&name, speaker.as_fd()).unwrap();
    let server = std::thread::spawn(move || stat_with_a_hand_built_record(&mut conn, record));
    r9::mount(speaker.as_fd(), None, point, MountFlags::MREPL, "").unwrap();
    let err = fs::metadata(point).expect_err("a record that is not one was taken");
    r9::unmount(None, point).unwrap();
    drop(speaker);
    drop(service);
    server.join().unwrap();
    err
}

/// A record that is not one is `InvalidData` — the std's own bounds, never
/// a slice past the record, never a short read: the kernel passes a
/// server's bytes through (its check is the two size prefixes), and the
/// std refuses a tail that runs past the record and a record that does
/// not hold its fixed part.
#[test]
fn a_stat_record_that_is_not_one_is_invalid_data() {
    let scratch = support::scratch("badstat");
    let overlong = stat_record(b"x", b"u", b"g", b"", 0xffff);
    let err = stat_through(scratch.path(), overlong);
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "an overlong owner tail: {err}");
    assert!(err.to_string().contains("not one whole stat record"), "{err}");
    let mut short = vec![0u8; 40];
    short[..2].copy_from_slice(&38u16.to_le_bytes());
    let err = stat_through(scratch.path(), short);
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "a record short of its fixed part: {err}");
}

/// A file opened remove-on-close goes with its dup's last close — a file
/// of `/env`, as the service device's postings do.
#[test]
fn a_file_opened_remove_on_close_goes_with_its_dup_s_last_close() {
    let name = PathBuf::from(format!("/env/STD_SUITE_ROC-{}", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .truncate(true)
        .remove_on_close(true)
        .open(&name)
        .unwrap();
    assert!(name.exists());
    let copy = file.try_clone().unwrap();
    drop(file);
    assert!(name.exists(), "the file went with its first close");
    drop(copy);
    assert!(!name.exists(), "the file outlived its dup's last close");
}

/// `bind` puts a file at a name that is there, and `unmount` takes it away
/// by the name it was bound from: what was under the binding is again.
#[test]
fn bind_and_unmount_put_a_file_at_a_name_and_take_it_away() {
    let scratch = support::scratch("bind");
    let (was, now) = (scratch.join("was"), scratch.join("now"));
    fs::write(&was, b"bound").unwrap();
    fs::write(&now, b"the file that was there").unwrap();
    r9::bind(&was, &now, MountFlags::MREPL).unwrap();
    assert_eq!(fs::read(&now).unwrap(), b"bound", "what was bound is not at the new name");
    r9::unmount(Some(&was), &now).unwrap();
    assert_eq!(fs::read(&now).unwrap(), b"the file that was there", "the binding did not leave");
    assert_eq!(fs::read(&was).unwrap(), b"bound");
}

/// A binding is made at a name that is there, as bind(2) says (`old` is
/// the name of an existing file): at a name that is not, the call is
/// `NotFound` and nothing is bound.
#[test]
fn bind_at_a_name_that_is_not_there_is_not_found() {
    let scratch = support::scratch("nobind");
    let (was, now) = (scratch.join("was"), scratch.join("now"));
    fs::write(&was, b"bound").unwrap();
    let err = r9::bind(&was, &now, MountFlags::MREPL)
        .expect_err("a bind at a name that is not there was taken");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
    assert!(!now.exists(), "something was bound at the name");
    assert_eq!(r9::unmount(Some(&was), &now).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

/// A union directory lists each of its members, bound before or after,
/// and a lookup falls through the chain (plan 13-01's fix: until it, the
/// listing showed the head alone).
#[test]
fn a_union_directory_lists_each_member_and_lookups_fall_through() {
    let scratch = support::scratch("union");
    let (head, behind) = (scratch.join("head"), scratch.join("behind"));
    fs::create_dir(&head).unwrap();
    fs::create_dir(&behind).unwrap();
    fs::write(head.join("in-head"), b"h").unwrap();
    fs::write(behind.join("in-behind"), b"b").unwrap();
    r9::bind(&head, &behind, MountFlags::MBEFORE).unwrap();
    assert_eq!(fs::read(behind.join("in-head")).unwrap(), b"h");
    assert_eq!(
        fs::read(behind.join("in-behind")).unwrap(),
        b"b",
        "the lookup did not fall through"
    );
    let mut listed: Vec<String> = fs::read_dir(&behind)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    listed.sort();
    assert_eq!(listed, ["in-behind", "in-head"]);
}

/// `rfork_self(RFFDG)` makes the caller's descriptor table a copy: what
/// it held still works, and what it opens from there is its own.
#[test]
fn rfork_self_copies_the_descriptor_table_and_what_it_held_still_works() {
    let (mut reader, mut writer) = io::pipe().unwrap();
    r9::rfork_self(Rfork::RFFDG).unwrap();
    writer.write_all(b"after the rfork").unwrap();
    drop(writer);
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    assert_eq!(said, "after the rfork");
    let scratch = support::scratch("rfork");
    fs::write(scratch.join("f"), b"after").unwrap();
    assert_eq!(fs::read(scratch.join("f")).unwrap(), b"after");
}

/// A service is posted under `/srv`, opened by its name, and the name is
/// one: a second posting of it is refused — by the kernel's `create(2)`
/// before the service device is reached (`create: file exists`; the
/// device's own words are `devsrv: name exists`).
#[test]
fn a_service_is_posted_and_opened_by_its_name() {
    let (mut reader, writer) = io::pipe().unwrap();
    let name = format!("stdsuite-{}", std::process::id());
    let posting = r9::post_service(&name, writer.as_fd()).unwrap();
    let err = r9::post_service(&name, writer.as_fd())
        .expect_err("a second posting of the name was taken");
    assert!(err.to_string().contains("file exists"), "a name posted twice: {err}");
    let mut client = OpenOptions::new().write(true).open(format!("/srv/{name}")).unwrap();
    drop(writer);
    drop(posting);
    client.write_all(b"through the service").unwrap();
    drop(client);
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    assert_eq!(said, "through the service");
}

/// `fork` gives a child its parent waits for: the pid, the exit message,
/// and the code it spells.
#[test]
fn fork_gives_a_child_its_parent_waits_for() {
    // SAFETY: this process has the one thread (libtest runs a test on its
    // child's main thread, and nothing is spawned before the fork); the
    // child exits at once and touches nothing of the parent's but its own
    // copy.
    let pid = unsafe { r9::fork(|| std::process::exit(9)) }.unwrap();
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!((told.pid(), told.message(), told.code()), (pid, b"9".as_slice(), Some(9)));
    assert!(told.code() != Some(0));
}

/// A note reaches the installed handler — the note's own text — and
/// `Continue` answers `NCONT`: the interrupted code goes on, and the
/// program is here to say the handler ran once.
#[test]
fn a_note_reaches_the_installed_handler_and_continue_goes_on() {
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    static HEARD: AtomicBool = AtomicBool::new(false);
    fn handle(note: &[u8]) -> Action {
        SEEN.fetch_add(1, Ordering::SeqCst);
        if note == b"interrupt" {
            HEARD.store(true, Ordering::SeqCst);
        }
        Action::Continue
    }
    note::on_note(handle).unwrap();
    let me = std::process::id();
    let mut file = OpenOptions::new().write(true).open(format!("/proc/{me}/note")).unwrap();
    file.write_all(b"interrupt").unwrap();
    drop(file);
    assert_eq!(SEEN.load(Ordering::SeqCst), 1, "the handler did not see the note");
    assert!(HEARD.load(Ordering::SeqCst), "the handler was handed another text");
}

/// A handler that answers `Default` gives the note its `NDFLT`: a forked
/// child writes the note to its own `/proc/PID/note` and ends with the
/// note's text as the status its parent reads.
#[test]
fn a_default_handler_ends_the_process_with_the_note_as_its_message() {
    // SAFETY: this process has the one thread; the child installs its
    // handler, writes its own note and ends, touching nothing of the
    // parent's.
    let pid = unsafe {
        r9::fork(|| {
            fn ending(_: &[u8]) -> Action {
                Action::Default
            }
            note::on_note(ending).unwrap();
            let me = std::process::id();
            let mut file =
                OpenOptions::new().write(true).open(format!("/proc/{me}/note")).unwrap();
            let _ = file.write_all(b"interrupt");
            r9::exit(b"the note did not end it")
        })
    }
    .unwrap();
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.pid(), pid);
    assert_eq!(
        told.message(),
        b"interrupt",
        "the child ended with {:?}",
        String::from_utf8_lossy(told.message())
    );
}

/// The std's wake note is answered `NCONT` before the handler is
/// consulted: a timed park woken by its peer — a wake note across
/// processes — survives a handler that would otherwise end it.
#[test]
fn a_timed_park_s_wake_note_is_answered_before_the_handler() {
    fn ending(_: &[u8]) -> Action {
        Action::Default
    }
    note::on_note(ending).unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let receiver = std::thread::spawn(move || rx.recv_timeout(Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(20));
    tx.send(()).unwrap();
    let got = receiver.join().expect("the receiver's thread survived its wake note");
    assert!(got.is_ok(), "the receiver did not get the message: {got:?}");
}

/// `wait` answers `None` when no child is left: a `Command`'s child is
/// awaited by the thread the std started for it, and is no child of this
/// call's.
#[test]
fn wait_answers_none_when_no_child_is_left() {
    let output = support::again("process::child_exits_with_7").output().unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(r9::wait().unwrap(), None, "a Command's child was left for wait");
}
