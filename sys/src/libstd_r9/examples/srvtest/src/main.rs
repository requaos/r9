//! `srvtest` — `std::os::fd` over the kernel's descriptors (plan 09-19,
//! STD-02), the std gate's service leg.  The leg grows with the plan's
//! steps: the name space, the fork and a service posted and mounted
//! follow.
//!
//! Every check is a step in one sequence and names itself:
//! `srvtest: ok <name>`.  The first failure ends the program —
//! `srvtest: FAIL <name>: <what>`, exit 1 — and `srvtest: PASS <n>
//! checks` is the last line.  The gate requires that line with its count,
//! so a check that did not run cannot pass unseen.
//!
//! The venue is the guest's own: the gate has mounted an in-memory 9P
//! file server on /tmp (ramfs, run bare) and bound the kernel's network
//! device at /net with the loopback medium before the program runs.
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
//! No typed line of the gate's contains `=` (rc's own word delimiter;
//! rhello's head says it at length).  The program's own lines may.

use std::fmt::Display;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::process::{ChildStdin, Command, Stdio};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The file the descriptor checks read: `/tmp`, the ramfs tree.
const FD_FILE: &str = "/tmp/srvtest.fd";

/// What it holds.
const FD_TEXT: &str = "0123456789";

/// An `io::Result` as a check's outcome.
fn go<T>(r: io::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// `Ok` when `ok`, else the reason.
fn want(ok: bool, reason: impl Display) -> R {
    if ok { Ok(()) } else { Err(reason.to_string()) }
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

fn main() {
    println!("srvtest: std::os::fd over the kernel's descriptors");
    let checks: [(&str, fn() -> R); 10] = [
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
