//! `clitest` — the live checks no expect stage can make on its own (Phase
//! 11's D-07): the name-space tools at work where the shell's own name
//! space is not theirs.
//!
//! The smoke gate's shell shares its name space with every child, so a
//! `bind` typed at the console would change the boot's tree.  This
//! program's first act is a private name-space group of its own
//! (`rfork_self` with `Rfork::RFNAMEG`): every mutation below is the
//! program's own copy, and the shell's is untouched when it exits.
//!
//! Its discipline is `srvtest`'s: every check names itself
//! (`clitest: ok NAME`), the first failure ends the program
//! (`clitest: FAIL NAME: WHAT`, exit 1), and the last line is the verdict
//! with its count — which the gate requires exactly, so a check that did
//! not run cannot pass unseen.  No typed gate line contains `=` (rc's
//! own word delimiter).
//!
//! The tools run as the image's children, never through
//! `std::process::Command`'s spawn: the command and its stdio pipes are
//! built before the fork, the child calls `CommandExt::exec` (replacing
//! its image, the kernel's reason on failure), the parent waits with
//! `std::os::r9::wait` and reads the pipes.  The child shares this
//! program's private name space — `fork` copies nothing of the kind — so
//! each mutation lands where this program's checks look.
//!
//! The nine bind checks, in order, as the shell's own bind would be used:
//! `-c` with the default replace, a bare replace, `-a`, `-b`, the
//! after/before usage refusal, the three failure wordings and `-q`'s
//! silent success.  The `-c` check comes first because a replace would
//! discard the union the later checks build.  Then the leg's names leave
//! by `std::os::r9::unmount` in reverse — the donor's `unmount` tool is
//! staged nowhere, so the std call is where its semantics are proven.
//!
//! The seven mount checks: a Rust 9P server (`r9-9p`) over one end of a
//! pipe, the other posted at `/srv/clitest`; `mount -n` mounts it at
//! `/mnt` and `/mnt/hello` reads the server's bytes; `unmount` by the
//! service's name leaves the tree and the same posting mounts again;
//! without `-n` the kernel's own auth-descriptor refusal is the one line
//! (the `fauth` this era does not have); `-k` is accepted with its value
//! in no output; `-q` silences an open failure; `-a -b` is the usage;
//! and `-C` mounts.  Every mount child is forked before its server
//! thread starts, and the thread is joined before the next fork: no fork
//! in this program has another thread — `fork`'s contract, kept by
//! ordering — and each server's read returns once its mount is gone.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::r9::process::CommandExt;
use std::os::r9::{
    MountFlags, Rfork, exit, fork, mount as mount_at, post_service, rfork_self, unmount, wait,
};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The donor's usage line: what `bind -a -b x y` must print.
const USAGE: &str = "usage: bind [-q] [-b|-a|-c|-bc|-ac] new old";

/// The donor's usage line: what `mount -a -b x y` must print.
const MOUNT_USAGE: &str = "usage: mount [-a|-b] [-cnq] [-k keypattern] /srv/service dir [spec]";

/// What the live server's one file holds.
const HELLO: &[u8] = b"hello from the service\n";

/// What one `/bin/bind` or `/bin/mount` run said.
struct Ran {
    /// Its standard output.
    out: String,
    /// Its standard error.
    err: String,
    /// Its exit message, `exits(2)`'s — empty for success, its word for a
    /// refusal.
    status: Vec<u8>,
}

/// A child of this program: its pid and the pipes its streams were set
/// to.  `wait` reads them and reaps it.
struct Running {
    child: u32,
    out: io::PipeReader,
    err: io::PipeReader,
}

impl Running {
    /// The child's streams, its status, and its pid — which must be the
    /// fork's.
    fn wait(self) -> Result<Ran, String> {
        let (mut out, mut err) = (self.out, self.err);
        let mut out_text = String::new();
        let mut err_text = String::new();
        said(out.read_to_string(&mut out_text))?;
        said(err.read_to_string(&mut err_text))?;
        let gone = said(wait())?.ok_or("the child is not waitable")?;
        want(
            gone.pid() == self.child,
            format!("wait gave pid {}, the fork {}", gone.pid(), self.child),
        )?;
        Ok(Ran { out: out_text, err: err_text, status: gone.message().to_vec() })
    }
}

/// Any `Result` whose error says itself, as a check's outcome.
fn said<T, E: std::fmt::Display>(r: Result<T, E>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// `Ok` when `ok`, else the reason.
fn want(ok: bool, reason: impl std::fmt::Display) -> R {
    if ok { Ok(()) } else { Err(reason.to_string()) }
}

/// Bytes as the line says them.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether `name` resolves in this program's private name space.
fn resolves(name: &str) -> bool {
    std::fs::metadata(name).is_ok()
}

/// `program` with `args`, in this program's name space: the pipes and the
/// command are built before the fork, the child execs, the parent reads
/// them after `wait`.
fn start_image(program: &str, args: &[&str]) -> Result<Running, String> {
    let (out, out_end) = said(io::pipe())?;
    let (err, err_end) = said(io::pipe())?;
    let mut command = Command::new(program);
    // The child's stdin is this process's — never /dev/null: a private
    // /dev may be the environment device, and the std's null stream would
    // try to open a name that is not there.
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::from(out_end))
        .stderr(Stdio::from(err_end));
    // SAFETY: no other thread is running at any call of this program — the
    // mount leg forks its child before it starts the server thread and
    // joins that thread before its next fork — and the child touches
    // nothing of the parent's before it execs: its command and the pipe
    // ends are its own copies.
    let child = said(unsafe {
        fork(move || {
            let error = command.exec();
            let _ = write!(io::stderr(), "clitest: exec {program}: {error}\n");
            exit(b"exec")
        })
    })?;
    Ok(Running { child, out, err })
}

/// `program` run to its end in this program's name space.
fn run_image(program: &str, args: &[&str]) -> Result<Ran, String> {
    start_image(program, args)?.wait()
}

/// `/bin/bind` with `args`, in this program's name space.
fn run_bind(args: &[&str]) -> Result<Ran, String> {
    run_image("/bin/bind", args)
}

/// A bind that must succeed: the empty status, nothing on either stream.
fn quiet_ok(ran: &Ran, what: &str) -> R {
    want(
        ran.status.is_empty() && ran.out.is_empty() && ran.err.is_empty(),
        format!(
            "{what}: status `{}`, stdout `{}`, stderr `{}`",
            text(&ran.status),
            ran.out.trim_end(),
            ran.err.trim_end()
        ),
    )
}

/// 1. `bind -c #e /dev`: the create flag with the default replace, and the
/// environment device's `path` answers through the new `/dev`.
fn bind_c_default_replaces_dev() -> R {
    let ran = run_bind(&["-c", "#e", "/dev"])?;
    quiet_ok(&ran, "bind -c #e /dev")?;
    want(resolves("/dev/path"), "/dev/path does not resolve after bind -c #e /dev")
}

/// 2. `bind #e /dev` again: the bare replace, after check 1's `-c`.
fn bind_replaces_dev_again() -> R {
    let ran = run_bind(&["#e", "/dev"])?;
    quiet_ok(&ran, "bind #e /dev")?;
    want(resolves("/dev/path"), "/dev/path does not resolve after bind #e /dev")
}

/// 3. `bind -a #d /dev`: `#d` unioned after the replacement, so fd 0
/// answers through `/dev/0`.
fn bind_a_after_union() -> R {
    let ran = run_bind(&["-a", "#d", "/dev"])?;
    quiet_ok(&ran, "bind -a #d /dev")?;
    want(resolves("/dev/0"), "/dev/0 does not resolve through #d after bind -a #d /dev")
}

/// 4. `bind -b #c /dev`: `#c` unioned before the union, so the console
/// answers through `/dev/cons`.
fn bind_b_before_union() -> R {
    let ran = run_bind(&["-b", "#c", "/dev"])?;
    quiet_ok(&ran, "bind -b #c /dev")?;
    want(resolves("/dev/cons"), "/dev/cons does not resolve through #c after bind -b #c /dev")
}

/// 5. `bind -a -b x y`: the usage line and the `usage` status — the
/// tool's check fires before the kernel's.
fn bind_after_and_before_is_usage() -> R {
    let ran = run_bind(&["-a", "-b", "x", "y"])?;
    want(ran.status == b"usage", format!("status `{}`, want `usage`", text(&ran.status)))?;
    want(ran.out.is_empty(), format!("stdout `{}`", ran.out.trim_end()))?;
    want(ran.err.trim_end() == USAGE, format!("stderr `{}`, want `{USAGE}`", ran.err.trim_end()))
}

/// 6. `bind /no/such /dev`: a new name that is not there, worded with
/// that name.
fn bind_missing_new_wording() -> R {
    let ran = run_bind(&["/no/such", "/dev"])?;
    want(ran.status == b"bind", format!("status `{}`, want `bind`", text(&ran.status)))?;
    want(ran.out.is_empty(), format!("stdout `{}`", ran.out.trim_end()))?;
    want(
        ran.err.starts_with("bind: /no/such: "),
        format!("stderr `{}` does not begin `bind: /no/such: `", ran.err.trim_end()),
    )
}

/// 7. `bind #e /no/such`: the old name that is not there, worded with
/// that name even though the new one is.
fn bind_missing_old_wording() -> R {
    let ran = run_bind(&["#e", "/no/such"])?;
    want(ran.status == b"bind", format!("status `{}`, want `bind`", text(&ran.status)))?;
    want(
        ran.err.starts_with("bind: /no/such: "),
        format!("stderr `{}` does not begin `bind: /no/such: `", ran.err.trim_end()),
    )
}

/// 8. `bind #e /dev/cons`: a directory onto a file, refused by the
/// kernel — both names are there, so the wording names both and the
/// kernel's reason.
fn bind_file_target_wording() -> R {
    let ran = run_bind(&["#e", "/dev/cons"])?;
    want(ran.status == b"bind", format!("status `{}`, want `bind`", text(&ran.status)))?;
    want(
        ran.err.starts_with("bind #e /dev/cons: "),
        format!("stderr `{}` does not begin `bind #e /dev/cons: `", ran.err.trim_end()),
    )
}

/// 9. `bind -q /no/such /dev`: a failed bind swallowed — the empty
/// status and nothing written.
fn bind_q_silent() -> R {
    let ran = run_bind(&["-q", "/no/such", "/dev"])?;
    want(
        ran.status.is_empty() && ran.out.is_empty() && ran.err.is_empty(),
        format!(
            "bind -q /no/such /dev: status `{}`, stdout `{}`, stderr `{}`",
            text(&ran.status),
            ran.out.trim_end(),
            ran.err.trim_end()
        ),
    )
}

/// The bind leg's names leave by name in reverse — `#c`, `#d`, then `#e`
/// at `/dev` — the donor's `unmount` semantics, proven through the std.
fn leave_by_name() -> R {
    for name in ["#c", "#d", "#e"] {
        said(unmount(Some(Path::new(name)), Path::new("/dev")))
            .map_err(|why| format!("unmount {name} from /dev: {why}"))?;
    }
    Ok(())
}

// The mount leg: a two-node 9P tree served by `r9-9p` over a pipe, the
// kernel its client, and the image's `/bin/mount` as this program's child.

/// Where a fid of the live tree stands.
#[derive(Clone, Copy, PartialEq)]
enum At {
    /// The root directory.
    Root,
    /// The one file, `hello`.
    Hello,
}

/// The node's qid: its number and kind.
fn qid(at: At) -> r9_9p::Qid {
    match at {
        At::Root => r9_9p::Qid::new(r9_9p::Qid::QTDIR, 0, 1),
        At::Hello => r9_9p::Qid::new(r9_9p::Qid::QTFILE, 0, 2),
    }
}

/// The live tree: a root directory and one file of known bytes.
struct Tree;

impl r9_9p::Handler for Tree {
    type Aux = At;

    fn name(&self) -> &str {
        "clitest"
    }

    fn attach(
        &mut self,
        fid: &mut r9_9p::Fid<At>,
        _uname: &[u8],
        aname: &[u8],
    ) -> r9_9p::Result<r9_9p::Qid> {
        if !aname.is_empty() {
            return Err(format!("unknown specifier in attach: {}", String::from_utf8_lossy(aname)));
        }
        fid.aux = Some(At::Root);
        Ok(qid(At::Root))
    }

    fn clone(&mut self, from: &r9_9p::Fid<At>, to: &mut r9_9p::Fid<At>) -> r9_9p::Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut r9_9p::Fid<At>, name: &[u8]) -> r9_9p::Result<r9_9p::Qid> {
        match (fid.aux, name) {
            (Some(At::Root), b".") => Ok(qid(At::Root)),
            (Some(At::Root), b"hello") => {
                fid.aux = Some(At::Hello);
                Ok(qid(At::Hello))
            }
            (_, _) => Err(format!("{}: does not exist", String::from_utf8_lossy(name))),
        }
    }

    fn read(
        &mut self,
        fid: &mut r9_9p::Fid<At>,
        offset: i64,
        buf: &mut [u8],
    ) -> r9_9p::Result<usize> {
        if fid.aux != Some(At::Hello) {
            return Ok(0);
        }
        let from = usize::try_from(offset).map_err(|_| "offset before the start".to_string())?;
        let data = HELLO.get(from..).unwrap_or(&[]);
        let got = data.len().min(buf.len());
        buf[..got].copy_from_slice(&data[..got]);
        Ok(got)
    }

    fn write(
        &mut self,
        _fid: &mut r9_9p::Fid<At>,
        _offset: i64,
        _data: &[u8],
    ) -> r9_9p::Result<u32> {
        Err("read-only".into())
    }

    fn stat(&mut self, fid: &r9_9p::Fid<At>) -> r9_9p::Result<r9_9p::Stat> {
        let at = fid.aux.ok_or_else(|| "a fid at nothing".to_string())?;
        Ok(r9_9p::Stat {
            r#type: 0,
            dev: 0,
            qid: qid(at),
            mode: match at {
                At::Root => r9_9p::DMDIR | 0o755,
                At::Hello => 0o644,
            },
            atime: 0,
            mtime: 0,
            length: match at {
                At::Root => 0,
                At::Hello => HELLO.len() as i64,
            },
            name: match at {
                At::Root => Vec::new(),
                At::Hello => b"hello".to_vec(),
            },
            uid: fid.uid.clone(),
            gid: b"glenda".to_vec(),
            muid: Vec::new(),
        })
    }
}

/// A service posted and mounted: the posting, this end the kernel speaks
/// over, and the server thread's handle.
struct Live {
    posting: File,
    speaker: io::PipeWriter,
    server: thread::JoinHandle<String>,
}

thread_local! {
    static SERVICE: RefCell<Option<Live>> = const { RefCell::new(None) };
}

/// The server thread over `conn`: it answers until its read returns, and
/// says how that ended.
fn start_server(conn: File) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut conn = conn;
        let mut tree = Tree;
        match r9_9p::serve(&mut conn, &mut tree) {
            Ok(()) => String::new(),
            Err(error) => format!("the server ended by an error: {error}"),
        }
    })
}

/// A pipe, the server's end, and the other posted at `/srv/clitest`; the
/// mount child is forked *before* the server thread starts, so no fork
/// has another thread.
fn mount_live(args: &[&str]) -> Result<(Ran, Live), String> {
    let (server_end, speaker) = said(io::pipe())?;
    let conn = File::from(OwnedFd::from(server_end));
    let posting = said(post_service("clitest", speaker.as_fd()))?;
    let running = start_image("/bin/mount", args)?;
    let server = start_server(conn);
    let ran = running.wait()?;
    Ok((ran, Live { posting, speaker, server }))
}

/// The live service leaves: `unmount(None, "/mnt")` takes the mount, the
/// posting and this end go, and the server's read returns.
fn finish(live: Live) -> R {
    said(unmount(None, Path::new("/mnt")))?;
    let after = std::fs::read("/mnt/hello").map_err(|error| error.to_string());
    want(after.is_err(), format!("after the unmount, /mnt/hello reads {after:?}"))?;
    let Live { posting, speaker, server } = live;
    drop(speaker);
    drop(posting);
    let report = server.join().map_err(|_| "the server thread panicked".to_string())?;
    want(report.is_empty(), format!("the server's read returned `{report}`"))
}

/// 1. `mount -n /srv/clitest /mnt`: the empty status, and `/mnt/hello`
/// reads the server's bytes.  The service stays mounted for check 2.
fn mount_n_service() -> R {
    let (ran, live) = mount_live(&["-n", "/srv/clitest", "/mnt"])?;
    quiet_ok(&ran, "mount -n /srv/clitest /mnt")?;
    let hello = said(std::fs::read("/mnt/hello"))?;
    want(hello == HELLO, format!("/mnt/hello reads {hello:?}, want {HELLO:?}"))?;
    SERVICE.with(|held| *held.borrow_mut() = Some(live));
    Ok(())
}

/// 2. `unmount(Some("/srv/clitest"), "/mnt")`: the mount leaves by the
/// service's name, `/mnt/hello` resolves no more, and the same posting
/// mounts again (the srvtest shape) before it leaves for the rest.
fn mount_unmount_by_name() -> R {
    let live = SERVICE.with(|held| held.borrow_mut().take()).ok_or("the service is not mounted")?;
    said(unmount(Some(Path::new("/srv/clitest")), Path::new("/mnt")))
        .map_err(|why| format!("unmount(/srv/clitest, /mnt): {why}"))?;
    let after = std::fs::read("/mnt/hello").map_err(|error| error.to_string());
    want(
        after.as_ref().is_err_and(|why| {
            why.contains("'/mnt/hello'")
                && (why.contains("not found") || why.contains("does not exist"))
        }),
        format!("after the unmount by name, /mnt/hello reads {after:?}"),
    )?;
    said(mount_at(live.speaker.as_fd(), None, Path::new("/mnt"), MountFlags::MREPL, ""))
        .map_err(|why| format!("mounted again over the same posting: {why}"))?;
    let hello = said(std::fs::read("/mnt/hello"))?;
    want(hello == HELLO, format!("mounted again, /mnt/hello reads {hello:?}"))?;
    finish(live)
}

/// 3. Without `-n`, `/bin/mount /srv/clitest /mnt` writes the kernel's own
/// refusal and exits `mount`; the mount did not happen.
fn mount_auth_refusal() -> R {
    let (server_end, speaker) = said(io::pipe())?;
    let conn = File::from(OwnedFd::from(server_end));
    let posting = said(post_service("clitest", speaker.as_fd()))?;
    // No server thread: the refusal answers before any 9P message.
    let ran = run_image("/bin/mount", &["/srv/clitest", "/mnt"])?;
    drop(posting);
    drop(speaker);
    drop(conn);
    want(ran.status == b"mount", format!("status `{}`, want `mount`", text(&ran.status)))?;
    want(ran.out.is_empty(), format!("stdout `{}`", ran.out.trim_end()))?;
    want(
        ran.err.trim_end() == "mount: auth fd unsupported this era (D-02)",
        format!("stderr `{}`, want the kernel's own refusal", ran.err.trim_end()),
    )?;
    let after = std::fs::read("/mnt/hello").map_err(|error| error.to_string());
    want(after.is_err(), format!("the refused mount left /mnt/hello reading {after:?}"))
}

/// 4. `mount -n -k proto=p9any /srv/clitest /mnt`: the value parsed, the
/// empty status, and the key in no output.
fn mount_k_accepted() -> R {
    const KEY: &str = "proto=p9any";
    let (ran, live) = mount_live(&["-n", "-k", KEY, "/srv/clitest", "/mnt"])?;
    quiet_ok(&ran, "mount -n -k proto=p9any /srv/clitest /mnt")?;
    want(
        !ran.out.contains(KEY) && !ran.err.contains(KEY),
        format!(
            "the key reached a stream: stdout `{}`, stderr `{}`",
            ran.out.trim_end(),
            ran.err.trim_end()
        ),
    )?;
    let hello = said(std::fs::read("/mnt/hello"))?;
    want(hello == HELLO, format!("/mnt/hello reads {hello:?}"))?;
    finish(live)
}

/// 5. `mount -q /no/srv /mnt`: the open failure swallowed — the empty
/// status and nothing written.
fn mount_q_silent() -> R {
    let ran = run_image("/bin/mount", &["-q", "/no/srv", "/mnt"])?;
    want(
        ran.status.is_empty() && ran.out.is_empty() && ran.err.is_empty(),
        format!(
            "mount -q /no/srv /mnt: status `{}`, stdout `{}`, stderr `{}`",
            text(&ran.status),
            ran.out.trim_end(),
            ran.err.trim_end()
        ),
    )
}

/// 6. `mount -a -b x y`: the donor's usage line and the `usage` status.
fn mount_after_and_before_is_usage() -> R {
    let ran = run_image("/bin/mount", &["-a", "-b", "x", "y"])?;
    want(ran.status == b"usage", format!("status `{}`, want `usage`", text(&ran.status)))?;
    want(ran.out.is_empty(), format!("stdout `{}`", ran.out.trim_end()))?;
    want(
        ran.err.trim_end() == MOUNT_USAGE,
        format!("stderr `{}`, want `{MOUNT_USAGE}`", ran.err.trim_end()),
    )
}

/// 7. `mount -n -C /srv/clitest /mnt`: the cache flag accepted with the
/// empty status, then the mount leaves.
fn mount_c_cache() -> R {
    let (ran, live) = mount_live(&["-n", "-C", "/srv/clitest", "/mnt"])?;
    quiet_ok(&ran, "mount -n -C /srv/clitest /mnt")?;
    let hello = said(std::fs::read("/mnt/hello"))?;
    want(hello == HELLO, format!("/mnt/hello reads {hello:?}"))?;
    finish(live)
}

/// The exact verdict line the gate requires, with the count it pins.
const VERDICT: &str = "clitest: PASS 16 checks";

fn main() {
    if let Err(why) = rfork_self(Rfork::RFNAMEG) {
        println!("clitest: FAIL private-namespace: {why}");
        exit(b"clitest");
    }
    println!("clitest: the bind and mount legs in a private name space");
    let checks: [(&str, fn() -> R); 16] = [
        ("bind-c-default-replace", bind_c_default_replaces_dev),
        ("bind-replace-after-c", bind_replaces_dev_again),
        ("bind-a-after-replace", bind_a_after_union),
        ("bind-b-before-union", bind_b_before_union),
        ("bind-a-b-usage", bind_after_and_before_is_usage),
        ("bind-missing-new-wording", bind_missing_new_wording),
        ("bind-missing-old-wording", bind_missing_old_wording),
        ("bind-file-target-wording", bind_file_target_wording),
        ("bind-q-silent", bind_q_silent),
        ("mount-n-service", mount_n_service),
        ("mount-unmount-by-name", mount_unmount_by_name),
        ("mount-auth-refusal", mount_auth_refusal),
        ("mount-k-accepted", mount_k_accepted),
        ("mount-q-silent", mount_q_silent),
        ("mount-a-b-usage", mount_after_and_before_is_usage),
        ("mount-c-cache", mount_c_cache),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("clitest: ok {name}"),
            Err(what) => {
                println!("clitest: FAIL {name}: {what}");
                exit(b"clitest");
            }
        }
    }
    match leave_by_name() {
        Ok(()) => println!("clitest: ok unmount-by-name"),
        Err(what) => {
            println!("clitest: FAIL unmount-by-name: {what}");
            exit(b"clitest");
        }
    }
    assert_eq!(checks.len(), 16, "the verdict line names the checks");
    println!("{VERDICT}");
}
