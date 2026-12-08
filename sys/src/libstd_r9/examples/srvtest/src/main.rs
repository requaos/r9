//! `srvtest` — `std::os::fd` over the kernel's descriptors, and
//! `std::os::r9` over its name space and its fork (plan 09-19, STD-02),
//! the std gate's service leg.  The leg grows with the plan's steps: a
//! service posted and mounted follows.
//!
//! Every check is a step in one sequence and names itself:
//! `srvtest: ok <name>`.  The first failure ends the program —
//! `srvtest: FAIL <name>: <what>`, exit 1 — and `srvtest: PASS <n>
//! checks` is the last line.  The gate requires that line with its count,
//! so a check that did not run cannot pass unseen.
//!
//! The venue is the guest's own: the gate has mounted an in-memory 9P
//! file server on /tmp (ramfs, run bare) and given the kernel's network
//! device the loopback medium before the program runs.
//!
//! First of all the leg, the fork — `fork` is safe while this process
//! has the one thread, and every check after makes threads:
//!
//!   * the fork is the donor's `fork(2)`: the child — a copy of this
//!     image — has forked nothing, so its own `wait()` says so; it writes
//!     its pid to a pipe it inherited and exits with a code; `wait()`
//!     answers its pid and the code, and then that no child is left;
//!   * the child's arena is its own: a large buffer filled before the
//!     fork is whole after the child is gone, and one taken zeroed after
//!     it holds zeros.
//!
//! What is checked — `std::os::fd`, r9's copy of upstream's module:
//!
//!   * a `File`'s descriptor is the kernel's own number: `#d/N` is a dup
//!     of the calling process's fd N, so a read through it begins where
//!     the `File`'s stopped;
//!   * `OwnedFd::try_clone` is a dup(2) — another number for the same
//!     open file, made where the original stood; and then the two offsets
//!     part, pinned as the kernel has it and named: on r9 a channel is a
//!     value (`Chan::dup`), where Plan 9 would keep the one offset;
//!   * `File` → `OwnedFd` → `File` moves the one descriptor (the number
//!     stays, the read goes on), and `into_raw_fd`, `from_raw_fd` and
//!     `borrow_raw` are the same one;
//!   * a dropped `OwnedFd` is closed: its slot is the lowest free one
//!     again, and the next open takes it;
//!   * the standard streams are descriptors 0, 1 and 2, by `as_raw_fd`
//!     and through `as_fd`, the handles and their locks;
//!   * a pipe's ends through `OwnedFd` — and the writer's going is the
//!     reader's end of file, so the conversion kept no second writer;
//!   * a child's streams: a `ChildStdout` as an `OwnedFd`, an `OwnedFd`
//!     as a `ChildStdin`;
//!   * `IsTerminal` for the two descriptor types: the console yes,
//!     `/dev/null` no;
//!   * `OwnedFd` is its descriptor's size, the invalid value its niche:
//!     `Option<OwnedFd>` is 4 bytes;
//!   * the three socket types lend their descriptors — a listener's ctl,
//!     a stream's data, a socket's data — and a clone of the listener's
//!     that goes does not close it.
//!
//! And — `std::os::r9`, r9's own module.  The name space is rc's too (a
//! process shares it with the one that forked it), so every check leaves
//! it as it found it:
//!
//!   * a thread's descriptor is the family's, and after `rfork_self(RFFDG)`
//!     there it is the thread's alone: `#d/N` of a number it opened opens
//!     here no more;
//!   * after `rfork_self(RFNAMEG)` there, a bind the thread makes is not
//!     in this process's name space;
//!   * the bind leg the storage gate handed on to this plan (`#S` after
//!     `/dev`): `/dev/sdctl` opens through the union, and `/dev` lists
//!     the head alone — the finding deferred from plan 13-01, named here
//!     as the kernel has it — and the bind leaves by its name;
//!   * what `bind` and `unmount` refuse, in the kernel's words;
//!   * a service posted — the donor's `postfd`: a file of `/srv` at 0600
//!     that is the descriptor's file to a client, kept by a dup of the
//!     posting and gone with the last of them; and what it refuses;
//!   * `OpenOptionsExt` and `PermissionsExt`: a new file's mode, the
//!     remove-on-close of `/env`'s files, and close-on-exec — a child's
//!     copy of the file goes at its exec;
//!   * what `mount` refuses before any file server answers, in the
//!     kernel's words.
//!
//! No typed line of the gate's contains `=` (rc's own word delimiter;
//! rhello's head says it at length).  The program's own lines may.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, IsTerminal, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::r9::fs::{OpenOptionsExt, PermissionsExt};
use std::os::r9::{MountFlags, Rfork, bind, fork, mount, post_service, rfork_self, unmount, wait};
use std::path::Path;
use std::process::{self, ChildStdin, Command, Stdio};
use std::sync::{Arc, Barrier, mpsc};
use std::thread;

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// A thread's outcome: its panic is a failure of its own.
fn joined(thrown: thread::JoinHandle<R>) -> R {
    match thrown.join() {
        Ok(answer) => answer,
        Err(_) => Err("the thread panicked".into()),
    }
}

/// A large buffer — of the allocator's arena, a layout of two mebibytes
/// or more: three.
const LARGE: usize = 3 * 1024 * 1024;

/// The file the descriptor checks read: `/tmp`, the ramfs tree.
const FD_FILE: &str = "/tmp/srvtest.fd";

/// What it holds.
const FD_TEXT: &str = "0123456789";

/// An `io::Result` as a check's outcome.
fn go<T>(r: io::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// Any `Result` whose error says itself, as a check's outcome.
fn said<T, E: Display>(r: Result<T, E>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// `Ok` when `ok`, else the reason.
fn want(ok: bool, reason: impl Display) -> R {
    if ok { Ok(()) } else { Err(reason.to_string()) }
}

/// A call refused in the kernel's words: the line says them, and the
/// check is that they carry `words`.
fn refuses<T>(r: io::Result<T>, words: &str, what: &str) -> R {
    match r {
        Ok(_) => Err(format!("{what} was not refused")),
        Err(err) => {
            println!("srvtest: {what}: {err}");
            want(err.to_string().contains(words), format!("`{err}` does not carry `{words}`"))
        }
    }
}

/// The names under `dir`, in order.
fn listing(dir: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for entry in go(fs::read_dir(dir))? {
        out.push(go(entry)?.file_name().to_string_lossy().into_owned());
    }
    out.sort();
    Ok(out)
}

/// The file written anew.
fn fd_venue() -> R {
    let mut file = go(File::create(FD_FILE))?;
    go(file.write_all(FD_TEXT.as_bytes()))
}

/// `n` bytes read through `reader`, as text.
fn take(reader: &mut impl Read, n: usize) -> Result<String, String> {
    let mut buf = vec![0u8; n];
    let mut got = 0;
    while got < n {
        let k = go(reader.read(&mut buf[got..]))?;
        if k == 0 {
            return Err(format!("end of file after {got} of {n} bytes"));
        }
        got += k;
    }
    Ok(String::from_utf8(buf).map_err(|e| e.to_string())?)
}

// The fork: `std::os::r9::fork` and `wait`.

/// The fork, and the wait: the child — a copy of this image under the
/// donor's `fork(2)` — has forked nothing, so its own `wait()` says so;
/// it writes its pid to a pipe it inherited and exits with a code;
/// `wait()` answers its pid and the code, and then that no child is left.
fn fork_child_is_waited() -> R {
    let (mut mine, theirs) = go(io::pipe())?;
    let me = process::id();
    // SAFETY: no other thread is running — this is the leg's first fork,
    // and no thread is made before it — and the child touches nothing of
    // the parent's but the pipe's end it was given: it allocates in its
    // own copy, and in an arena of its own.
    let forked = go(unsafe {
        fork(move || {
            let mut theirs = theirs;
            let waited = match wait() {
                Ok(None) => "none".to_string(),
                Ok(Some(child)) => format!("a child, {}", child.pid()),
                Err(err) => format!("an error, `{err}`"),
            };
            let _ = write!(theirs, "{} waited {waited}\n", process::id());
            process::exit(7)
        })
    })?;
    let mut said = String::new();
    go(mine.read_to_string(&mut said))?;
    let waited = go(wait())?;
    let again = go(wait())?;
    let child = said.trim().strip_suffix(" waited none").and_then(|pid| pid.parse::<u32>().ok());
    println!(
        "srvtest: fork gave {forked}; the child said `{}`; wait() gave {}, and then {}",
        said.trim(),
        waited.as_ref().map_or("nothing".to_string(), |w| {
            format!(
                "pid {} with the message `{}`, the code {:?}",
                w.pid(),
                String::from_utf8_lossy(w.message()),
                w.code()
            )
        }),
        again.as_ref().map_or("that no child is left".to_string(), |_| "a child again".into()),
    );
    want(
        forked != me
            && child == Some(forked)
            && waited
                .as_ref()
                .is_some_and(|w| w.pid() == forked && w.message() == b"7" && w.code() == Some(7))
            && again.is_none(),
        format!(
            "fork gave {forked}, this process being {me}; the child said `{}`; wait() gave {:?}, then {:?}",
            said.trim(),
            waited.as_ref().map(|w| (w.pid(), w.code())),
            again.as_ref().map(|w| w.pid())
        ),
    )
}

/// The child's arena is its own: a large buffer this process filled
/// before the fork is whole after the child is gone, and one taken zeroed
/// afterwards holds zeros — the child's own large buffer went to a
/// segment of its own, not to a page of this arena that would then be
/// handed out as never written.
fn fork_arenas_apart() -> R {
    let kept = vec![0x5a_u8; LARGE];
    let (mut mine, theirs) = go(io::pipe())?;
    // SAFETY: as the fork before's — no other thread is running, and the
    // child touches nothing of this process's, `kept` among it, but the
    // pipe's end.
    let forked = go(unsafe {
        fork(move || {
            let mut theirs = theirs;
            let own = vec![0xcd_u8; LARGE];
            let _ = theirs.write_all(&own[LARGE - 1..]);
            process::exit(0)
        })
    })?;
    let mut last = [0u8];
    go(mine.read_exact(&mut last))?;
    let gone = go(wait())?;
    let fresh = vec![0u8; LARGE];
    let whole = kept.iter().all(|&byte| byte == 0x5a);
    let zeros = fresh.iter().all(|&byte| byte == 0);
    println!(
        "srvtest: a large buffer filled before the fork is whole after the child ({whole}), \
         and one taken zeroed after it holds zeros ({zeros}); the child's own, of a segment \
         of its own, ended in {:02x}",
        last[0]
    );
    want(
        last[0] == 0xcd
            && gone.as_ref().is_some_and(|w| w.pid() == forked && w.code() == Some(0))
            && whole
            && zeros,
        format!(
            "the child's last byte {:02x}, its end {:?}; the buffer kept whole {whole}, \
             the fresh one zeros {zeros}",
            last[0],
            gone.as_ref().map(|w| w.code())
        ),
    )
}

/// A `File`'s descriptor is the kernel's own number: `#d/N` is the
/// calling process's fd N — the fd device answers a dup of it, as the
/// donor's dup(3) says ("identical to what would be returned from dup(n,
/// -1)") — so the read begins where the `File`'s stopped.
fn fd_is_the_kernels() -> R {
    fd_venue()?;
    let mut file = go(File::open(FD_FILE))?;
    let n = file.as_raw_fd();
    want(n > 2, format!("a file opened as fd {n}, under the standard streams' 0, 1 and 2"))?;
    let first = take(&mut file, 3)?;
    let mut same = go(File::open(format!("#d/{n}")))?;
    let rest = take(&mut same, FD_TEXT.len() - 3)?;
    println!("srvtest: fd {n} read `{first}`, and #d/{n} read on: `{rest}`");
    want(
        first == "012" && rest == "3456789",
        format!("`{first}` then `{rest}`: the second is not the first's read going on"),
    )
}

/// `OwnedFd::try_clone` is a dup(2): another number for the same open
/// file, made where the original stood — and then the two offsets part.
/// Pinned as the kernel has it, and named: on r9 a channel is a value
/// (`port/src/dat.rs`, `Chan::dup`), so the copy carries the offset away
/// with it; Plan 9 would keep the one offset for the two.
fn fd_owned_clone_is_dup() -> R {
    let mut file = go(File::open(FD_FILE))?;
    let n = file.as_raw_fd();
    let first = take(&mut file, 1)?;
    let owned: OwnedFd = file.into();
    let twin = go(owned.try_clone())?;
    let m = twin.as_raw_fd();
    let (mut one, mut two) = (File::from(owned), File::from(twin));
    let (x, x2) = (take(&mut one, 1)?, take(&mut one, 1)?);
    let (y, y2) = (take(&mut two, 1)?, take(&mut two, 1)?);
    println!(
        "srvtest: fd {n} read `{first}`, was cloned as {m}, and each then read `{x}{x2}` and `{y}{y2}`: \
         the clone began where the original stood, and their offsets part (a chan is a value on r9)"
    );
    want(
        n != m && x == "1" && x2 == "2" && y == "1" && y2 == "2",
        format!(
            "fds {n} and {m}, reading `{x}{x2}` and `{y}{y2}` after `{first}`: \
             a clone is another number, made at the original's offset, that then goes its own way"
        ),
    )
}

/// `File` → `OwnedFd` → `File` moves the one descriptor: the number
/// stays and the read goes on; `into_raw_fd`, `from_raw_fd` and
/// `borrow_raw` hand round the same one.
fn fd_file_owned_round_trip() -> R {
    let mut file = go(File::open(FD_FILE))?;
    let n = file.as_raw_fd();
    let first = take(&mut file, 4)?;
    let mut again = File::from(OwnedFd::from(file));
    let second = take(&mut again, 2)?;
    let raw: RawFd = again.into_raw_fd();
    // SAFETY: `raw` is the descriptor `again` owned and has just given
    // up; it is open, and nothing else owns it.
    let borrowed = unsafe { BorrowedFd::borrow_raw(raw) };
    let number = borrowed.as_raw_fd();
    let copy = go(borrowed.try_clone_to_owned())?;
    let copy_number = copy.as_raw_fd();
    drop(copy);
    // SAFETY: the same one open descriptor, owned by nobody since
    // `into_raw_fd` — `copy` was a dup of it, and is gone.
    let mut last = unsafe { File::from_raw_fd(raw) };
    let third = take(&mut last, FD_TEXT.len() - 6)?;
    println!(
        "srvtest: fd {n} through OwnedFd, a raw number, a borrow and a File again: \
         `{first}{second}{third}`, its clone {copy_number}"
    );
    want(
        n == raw && number == raw && copy_number != raw,
        format!(
            "the file was {n}, the raw number {raw}, the borrow {number}, the clone {copy_number}"
        ),
    )
}

/// A dropped `OwnedFd` is closed: its slot is the lowest free one again,
/// and the next open takes it.
fn fd_dropped_owned_is_closed() -> R {
    let owned: OwnedFd = go(File::open(FD_FILE))?.into();
    let n = owned.as_raw_fd();
    let beside: OwnedFd = go(File::open(FD_FILE))?.into();
    let m = beside.as_raw_fd();
    drop(owned);
    let third: OwnedFd = go(File::open(FD_FILE))?.into();
    let k = third.as_raw_fd();
    println!("srvtest: fds {n} and {m} open, {n} dropped, and the next open is {k}");
    want(
        m == n + 1 && k == n,
        format!(
            "open {n} and {m}, dropped {n}, the next open {k}: a dropped OwnedFd left its slot taken"
        ),
    )
}

/// The standard streams are descriptors 0, 1 and 2 — by `as_raw_fd` and
/// through `as_fd`, the handles and their locks.
fn fd_stdio_are_012() -> R {
    let got = (
        io::stdin().as_raw_fd(),
        io::stdout().as_raw_fd(),
        io::stderr().as_raw_fd(),
        io::stdin().lock().as_fd().as_raw_fd(),
        io::stdout().as_fd().as_raw_fd(),
        io::stderr().lock().as_fd().as_raw_fd(),
    );
    println!("srvtest: the standard streams, raw and borrowed, locked and not: {got:?}");
    want(got == (0, 1, 2, 0, 1, 2), format!("{got:?}, want (0, 1, 2, 0, 1, 2)"))
}

/// A pipe's ends through `OwnedFd`: the writer as an `OwnedFd` made a
/// `PipeWriter` again, the reader as an `OwnedFd` made a `PipeReader` —
/// and the writer's going is the reader's end of file, so the conversion
/// kept no second writer open.
fn fd_pipe_through_owned() -> R {
    let (reader, writer) = go(io::pipe())?;
    let (reader, writer): (OwnedFd, OwnedFd) = (reader.into(), writer.into());
    let mut writer = io::PipeWriter::from(writer);
    go(writer.write_all(b"through an OwnedFd"))?;
    drop(writer);
    let mut reader = io::PipeReader::from(reader);
    let mut text = String::new();
    go(reader.read_to_string(&mut text))?;
    println!("srvtest: a pipe's ends through OwnedFd carry `{text}`");
    want(
        text == "through an OwnedFd",
        format!("`{text}`: the pipe's text, or its end of file, did not come"),
    )
}

/// A child's streams are descriptors too: a `ChildStdout` as an
/// `OwnedFd`, an `OwnedFd` as a `ChildStdin`.
fn fd_child_streams() -> R {
    let mut child = go(Command::new("/bin/echo").arg("fd-child").stdout(Stdio::piped()).spawn())?;
    let stdout: OwnedFd = child.stdout.take().ok_or("the child has no stdout pipe")?.into();
    let mut said = String::new();
    go(File::from(stdout).read_to_string(&mut said))?;
    let status = go(child.wait())?;
    want(
        said.trim() == "fd-child" && status.success(),
        format!("the child said `{said}` with {status}"),
    )?;

    let (mut reader, writer) = go(io::pipe())?;
    let mut stdin = ChildStdin::from(OwnedFd::from(writer));
    go(stdin.write_all(b"a child's standard input"))?;
    drop(stdin);
    let mut text = String::new();
    go(reader.read_to_string(&mut text))?;
    println!(
        "srvtest: a ChildStdout read `{}`, a ChildStdin from an OwnedFd wrote `{text}`",
        said.trim()
    );
    want(
        text == "a child's standard input",
        format!("`{text}` through a ChildStdin made from an OwnedFd"),
    )
}

/// `IsTerminal` for the two descriptor types: the standard streams are
/// the console, `/dev/null` is not — and an `OwnedFd` of it answers as
/// its `File`, its borrow as itself.
fn fd_terminal() -> R {
    let file = go(File::open("/dev/null"))?;
    let owned: OwnedFd = go(File::open("/dev/null"))?.into();
    let got = (
        io::stdin().as_fd().is_terminal(),
        io::stdout().as_fd().is_terminal(),
        io::stderr().as_fd().is_terminal(),
        file.is_terminal(),
        owned.is_terminal(),
        owned.as_fd().is_terminal(),
    );
    println!(
        "srvtest: IsTerminal of stdin, stdout, stderr, /dev/null and an OwnedFd of it: {got:?}"
    );
    want(
        got == (true, true, true, false, false, false),
        format!("{got:?}, want (true, true, true, false, false, false)"),
    )
}

/// `OwnedFd` is its descriptor's size — the invalid value is its niche —
/// so `Option<OwnedFd>` is 4 bytes.
fn fd_option_is_4() -> R {
    let got = (size_of::<OwnedFd>(), size_of::<Option<OwnedFd>>(), size_of::<BorrowedFd<'_>>());
    want(
        got == (4, 4, 4),
        format!("OwnedFd, Option<OwnedFd> and BorrowedFd are {got:?} bytes, want (4, 4, 4)"),
    )
}

/// The three socket types lend their descriptors — a listener's ctl, a
/// stream's data, a socket's data: three open numbers; and a clone of the
/// listener's that goes does not close it (a conversation is more than
/// its descriptor, so no conversion from and to `OwnedFd` is offered for
/// these, and the clone is a borrow's to make).
fn fd_sockets() -> R {
    let listener = go(TcpListener::bind("127.0.0.1:0"))?;
    let local = go(listener.local_addr())?;
    let stream = go(TcpStream::connect(local))?;
    let (served, _) = go(listener.accept())?;
    let udp = go(UdpSocket::bind("127.0.0.1:0"))?;
    let (a, b, c) = (listener.as_raw_fd(), stream.as_fd().as_raw_fd(), udp.as_raw_fd());
    let copy = go(listener.as_fd().try_clone_to_owned())?;
    let d = copy.as_raw_fd();
    drop(copy);
    let after = go(listener.local_addr())?;
    drop((served, stream, udp, listener));
    println!(
        "srvtest: a listener's ctl is fd {a}, a stream's data {b}, a socket's {c}, the listener's clone {d}"
    );
    want(
        a > 2 && b > 2 && c > 2 && a != b && b != c && a != c && d != a && after == local,
        format!(
            "listener {a}, stream {b}, socket {c}, clone {d}: the descriptors, or the listener after its clone went"
        ),
    )
}

// The name space: `std::os::r9`.  A process shares its name space and its
// descriptor table with the processes it forked and was forked by without
// a flag between them — rc's children share rc's — so every check leaves
// both as it found them.

/// What a thread opened, with the thread still holding it — the caller
/// looks, then lets the thread go at their barrier and joins it — or the
/// thread's own words when it ended without saying.
fn opened(
    rx: mpsc::Receiver<RawFd>,
    opener: thread::JoinHandle<R>,
) -> Result<(RawFd, thread::JoinHandle<R>), String> {
    match rx.recv() {
        Ok(n) => Ok((n, opener)),
        Err(_) => match opener.join() {
            Ok(Err(why)) => Err(why),
            _ => Err("the thread ended without saying what it opened".into()),
        },
    }
}

/// A thread's descriptor is the family's: what a thread opens, this
/// process reaches by its number.  (The control for the check after.)
fn ns_thread_fd_is_the_familys() -> R {
    let (tx, rx) = mpsc::channel();
    let held = Arc::new(Barrier::new(2));
    let there = Arc::clone(&held);
    let opener = thread::spawn(move || -> R {
        let opened = go(File::open("/dev/null"))?;
        said(tx.send(opened.as_raw_fd()))?;
        there.wait();
        Ok(())
    });
    let (n, opener) = opened(rx, opener)?;
    let here = File::open(format!("#d/{n}")).is_ok();
    held.wait();
    joined(opener)?;
    println!("srvtest: a thread opened fd {n}, and #d/{n} opens here: {here}");
    want(here, format!("a thread's descriptor {n} is not this process's"))
}

/// After `rfork_self(Rfork::RFFDG)` in a thread, its table is its own: a
/// descriptor it opens there is not this process's.  The thread opens
/// until its table is nearly full — the kernel's holds 32 (`MAX_FDS`) — so
/// the number it reaches is far above this process's open ones.
fn ns_rfork_fdg() -> R {
    let (tx, rx) = mpsc::channel();
    let held = Arc::new(Barrier::new(2));
    let there = Arc::clone(&held);
    let opener = thread::spawn(move || -> R {
        rfork_self(Rfork::RFFDG).map_err(|e| format!("rfork_self(RFFDG) in a thread: {e}"))?;
        let mut opened = Vec::new();
        loop {
            opened.push(go(File::open("/dev/null"))?);
            if opened.last().unwrap().as_raw_fd() >= 24 {
                break;
            }
        }
        let n = opened.last().unwrap().as_raw_fd();
        said(tx.send(n))?;
        there.wait();
        Ok(())
    });
    let (n, opener) =
        opened(rx, opener).map_err(|why| format!("in a thread after rfork_self(RFFDG): {why}"))?;
    let here = File::open(format!("#d/{n}")).is_ok();
    held.wait();
    joined(opener)?;
    println!(
        "srvtest: a thread took a descriptor table of its own and opened fd {n}; #d/{n} opens here: {here}"
    );
    want(n >= 24 && !here, format!("fd {n} opened in a thread's own table opens here"))
}

/// After `rfork_self(Rfork::RFNAMEG)` in a thread, a bind it makes is in
/// its name space alone: not in this process's.
fn ns_rfork_nameg() -> R {
    let binder = thread::spawn(|| -> R {
        rfork_self(Rfork::RFNAMEG).map_err(|e| format!("rfork_self(RFNAMEG) in a thread: {e}"))?;
        bind(Path::new("#S"), Path::new("/dev"), MountFlags::MAFTER)
            .map_err(|e| format!("bind #S after /dev in a thread's own name space: {e}"))?;
        File::open("/dev/sdctl")
            .map(drop)
            .map_err(|e| format!("/dev/sdctl in the thread's own name space: {e}"))
    });
    joined(binder)?;
    let here = File::open("/dev/sdctl").is_ok();
    println!(
        "srvtest: a thread bound #S after /dev in a name space of its own; /dev/sdctl opens here: {here}"
    );
    want(!here, "the thread's bind reached this process's name space".to_string())
}

/// The bind leg the storage gate handed on to this plan
/// (`gates/x86_64/sd-r9.expect`'s note): `#S` bound after `/dev` —
/// `/dev/sdctl` opens through the union, and `/dev` lists the head alone
/// (the finding deferred from plan 13-01, pinned as the kernel has it) —
/// and the bind leaves by its name.
fn ns_bind_after() -> R {
    let before = File::open("/dev/sdctl").is_err();
    bind(Path::new("#S"), Path::new("/dev"), MountFlags::MAFTER)
        .map_err(|e| format!("bind #S after /dev: {e}"))?;
    // Whatever is found, the bind is undone: the name space is rc's too.
    let found = (|| -> R {
        let ctl = go(File::open("/dev/sdctl"))?;
        drop(ctl);
        let names = listing("/dev")?;
        let listed: Vec<&String> = names.iter().filter(|name| name.starts_with("sd")).collect();
        println!(
            "srvtest: /dev with #S bound after it: /dev/sdctl opens, and /dev lists {} names, \
             the storage device's among them: {listed:?}",
            names.len()
        );
        want(listed.is_empty(), format!("/dev listed the union's second member: {listed:?}"))
    })();
    let undone = unmount(Some(Path::new("#S")), Path::new("/dev"))
        .map_err(|e| format!("unmount #S from /dev: {e}"));
    let after = File::open("/dev/sdctl").is_err();
    found?;
    undone?;
    want(
        before && after,
        format!("/dev/sdctl was open before the bind or after the unbind: {before}, {after}"),
    )
}

/// What `bind` and `unmount` refuse: the kernel's words, and the std's
/// for a name it cannot hand on.
fn ns_bind_refuses() -> R {
    let both = MountFlags::MBEFORE | MountFlags::MAFTER;
    refuses(
        bind(Path::new("#S"), Path::new("/dev"), both),
        "bad flags",
        "bind before and after at once",
    )?;
    refuses(
        bind(Path::new("/no-such-device"), Path::new("/dev"), MountFlags::MREPL),
        "does not exist",
        "bind of a source that is not there",
    )?;
    refuses(
        bind(Path::new("#S\0"), Path::new("/dev"), MountFlags::MREPL),
        "NUL",
        "bind of a name with a NUL in it",
    )?;
    refuses(
        unmount(Some(Path::new("#S")), Path::new("/dev")),
        "",
        "unmount of a bind that is not there",
    )
}

/// A service posted — the donor's `postfd`: a file of `/srv` at 0600 that
/// is the descriptor's file to a client, kept by a dup of the posting and
/// gone with the last of them.
fn ns_post_service() -> R {
    let (mut mine, writer) = go(io::pipe())?;
    let service =
        post_service("srvtest", writer.as_fd()).map_err(|e| format!("post_service: {e}"))?;
    let found = (|| -> R {
        let names = listing("/srv")?;
        want(names.iter().any(|name| name == "srvtest"), format!("/srv holds {names:?}"))?;
        let mode = go(fs::metadata("/srv/srvtest"))?.permissions().mode();
        let mut client = go(OpenOptions::new().write(true).open("/srv/srvtest"))?;
        go(client.write_all(b"a client's bytes"))?;
        drop(client);
        let mut buf = [0u8; 16];
        let n = go(mine.read(&mut buf))?;
        let got = String::from_utf8_lossy(&buf[..n]).into_owned();
        println!(
            "srvtest: /srv/srvtest's mode word is {mode:o}; a client's write through it \
             read `{got}` at the pipe's other end"
        );
        want(mode & 0o777 == 0o600, format!("/srv/srvtest's mode word is {mode:o}"))?;
        want(got == "a client's bytes", format!("`{got}` came through the service"))
    })();
    // A dup of the posting keeps the entry; the last of them takes it.
    let twin = go(service.try_clone());
    drop(service);
    let kept = listing("/srv").map(|names| names.iter().any(|name| name == "srvtest"));
    drop(twin);
    let gone = listing("/srv").map(|names| !names.iter().any(|name| name == "srvtest"));
    found?;
    let (kept, gone) = (kept?, gone?);
    println!(
        "srvtest: the posting dropped with its clone alive, /srv lists srvtest: {kept}; \
         the clone dropped, it lists it: {}",
        !gone
    );
    want(
        kept && gone,
        format!(
            "the posting gone and its clone alive, /srv lists srvtest: {kept}; the clone gone: {}",
            !gone
        ),
    )
}

/// What `post_service` refuses: a name that is not one component of
/// `/srv`, here; a name already posted, in the kernel's words.
fn ns_post_refuses() -> R {
    let (_mine, writer) = go(io::pipe())?;
    refuses(
        post_service("not/one", writer.as_fd()),
        "one component",
        "post_service of a name with a slash in it",
    )?;
    let service =
        post_service("srvtest", writer.as_fd()).map_err(|e| format!("post_service: {e}"))?;
    let again = post_service("srvtest", writer.as_fd());
    drop(service);
    refuses(again, "exists", "post_service of a name already posted")
}

/// `OpenOptionsExt` and `PermissionsExt`: a new file's mode as asked and
/// as unasked — the kernel's service device keeps the bits it is given,
/// and the ramfs masks them by the parent directory's, as the donor's
/// ramfs does (`sys/src/cmd/ramfs.c`: the parent's and the asked and
/// 0666, its root 0775); a file of `/env` removed with its open's last
/// reference; the mode word read and set.
fn ns_openoptions() -> R {
    let asked_for =
        go(OpenOptions::new().write(true).create_new(true).mode(0o600).open("/tmp/srvtest.mode"))?;
    drop(asked_for);
    let unasked = go(File::create("/tmp/srvtest.plain"))?;
    drop(unasked);
    let asked = go(fs::metadata("/tmp/srvtest.mode"))?.permissions().mode() & 0o777;
    let plain = go(fs::metadata("/tmp/srvtest.plain"))?.permissions().mode() & 0o777;
    let service = go(OpenOptions::new().write(true).create_new(true).open("/srv/srvtest-unasked"))?;
    let unmasked = go(fs::metadata("/srv/srvtest-unasked"))?.permissions().mode() & 0o777;
    drop(service);
    go(fs::remove_file("/srv/srvtest-unasked"))?;

    let mut kept = go(OpenOptions::new()
        .write(true)
        .create_new(true)
        .remove_on_close(true)
        .open("/env/srvtest-var"))?;
    go(kept.write_all(b"a variable"))?;
    let twin = go(kept.try_clone())?;
    drop(kept);
    let held = Path::new("/env/srvtest-var").exists();
    drop(twin);
    let gone = !Path::new("/env/srvtest-var").exists();

    let mut word = Permissions::from_mode(0o644);
    let read = word.mode();
    word.set_mode(0o600 | 0x8000_0000);
    println!(
        "srvtest: in the ramfs a file asked 0600 is {asked:o} and one unasked {plain:o} \
         (its root is 0775); in the kernel's service device, which keeps the bits, one unasked is \
         {unmasked:o}; an /env file opened remove-on-close is there with its dup alive: {held}, \
         and with the dup gone: {gone}; a mode word reads {read:o} and takes {:o}",
        word.mode()
    );
    want(
        asked == 0o600
            && plain == 0o664
            && unmasked == 0o666
            && held
            && gone
            && read == 0o644
            && word.mode() == (0x8000_0000 | 0o600),
        format!(
            "mode {asked:o} (want 600), {plain:o} in the ramfs (want 664) and {unmasked:o} unmasked \
             (want 666); remove-on-close held {held}, gone {gone}; the mode word {read:o}, then {:o}",
            word.mode()
        ),
    )
}

/// `close_on_exec`: a file given as a child's standard input reaches the
/// child as it stands; opened close-on-exec, the child's copy of it goes
/// at the exec — the kernel's sweep, which the donor's libthread
/// `procexec` relies on — and the child has no standard input.
fn ns_close_on_exec() -> R {
    const TEXT: &[u8] = b"from a file of /tmp\n";
    let path = Path::new("/tmp/srvtest.stdin");
    go(fs::write(path, TEXT))?;
    let plain = go(File::open(path))?;
    let said = go(Command::new("/bin/cat").stdin(Stdio::from(plain)).output())?;
    let plain = String::from_utf8_lossy(&said.stdout).into_owned();
    let marked = go(OpenOptions::new().read(true).close_on_exec(true).open(path))?;
    let said = go(Command::new("/bin/cat").stdin(Stdio::from(marked)).output())?;
    let marked = String::from_utf8_lossy(&said.stdout).into_owned();
    let why = String::from_utf8_lossy(&said.stderr).trim().to_string();
    println!(
        "srvtest: cat's stdin from the file said `{}`; from the file opened close-on-exec \
         `{marked}` (the child's words on stderr: `{why}`)",
        plain.trim()
    );
    want(
        plain == String::from_utf8_lossy(TEXT) && marked.is_empty(),
        format!(
            "cat said `{plain}` from the file and `{marked}` from the file opened close-on-exec"
        ),
    )
}

/// What `mount` refuses before any file server answers, in the kernel's
/// words: a descriptor that is no 9P conversation, and an authentication
/// descriptor — this era has none (D-02).
fn ns_mount_refuses() -> R {
    let null = go(File::open("/dev/null"))?;
    refuses(
        mount(null.as_fd(), None, Path::new("/mnt"), MountFlags::MREPL, ""),
        "not a 9P connection",
        "mount of a file that is no conversation",
    )?;
    let (mine, theirs) = go(io::pipe())?;
    refuses(
        mount(theirs.as_fd(), Some(mine.as_fd()), Path::new("/mnt"), MountFlags::MREPL, ""),
        "auth fd",
        "mount with an auth fd",
    )
}

fn main() {
    println!(
        "srvtest: std::os::fd and std::os::r9 over the kernel's descriptors, name space and fork"
    );
    let checks: [(&str, fn() -> R); 22] = [
        ("fork-child-is-waited", fork_child_is_waited),
        ("fork-arenas-apart", fork_arenas_apart),
        ("fd-is-the-kernels", fd_is_the_kernels),
        ("fd-owned-clone-is-dup", fd_owned_clone_is_dup),
        ("fd-file-owned-round-trip", fd_file_owned_round_trip),
        ("fd-dropped-owned-is-closed", fd_dropped_owned_is_closed),
        ("fd-stdio-are-012", fd_stdio_are_012),
        ("fd-pipe-through-owned", fd_pipe_through_owned),
        ("fd-child-streams", fd_child_streams),
        ("fd-terminal", fd_terminal),
        ("fd-option-is-4", fd_option_is_4),
        ("fd-sockets", fd_sockets),
        ("ns-thread-fd-is-the-familys", ns_thread_fd_is_the_familys),
        ("ns-rfork-fdg", ns_rfork_fdg),
        ("ns-rfork-nameg", ns_rfork_nameg),
        ("ns-bind-after", ns_bind_after),
        ("ns-bind-refuses", ns_bind_refuses),
        ("ns-post-service", ns_post_service),
        ("ns-post-refuses", ns_post_refuses),
        ("ns-openoptions", ns_openoptions),
        ("ns-close-on-exec", ns_close_on_exec),
        ("ns-mount-refuses", ns_mount_refuses),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("srvtest: ok {name}"),
            Err(what) => {
                println!("srvtest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    println!("srvtest: PASS {} checks", checks.len());
}
