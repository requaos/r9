//! The donor's fork, done without `fork`: this image run again as the
//! serving child ([`CHILD`] marks it), with the conversation on its
//! standard input and, when it posts, the client end on its standard
//! output.  [`crate::postmount`] builds lib9p's `postmountsrv` on this;
//! servers that only post use it directly.
//!
//! A `/srv` entry is posted the way its donor posts it ([`Posting`]): held
//! by the server and gone with it (`ORCLOSE`), or written by the caller and
//! left behind (no `ORCLOSE`), as srv(1), boot, dns and paqfs do.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child as Process, Command, Stdio};
use std::time::Duration;

/// The serving child's first argument: `--child`, or
/// `--child=<mode>/<srvname>` when it holds a posting (`mode` in octal).
pub const CHILD: &str = "--child";

/// How a `/srv` entry is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posting {
    /// `create(OWRITE|ORCLOSE, mode)` by the serving child, which holds it:
    /// the entry lasts while the server does.
    Held(u32),
    /// `create(OWRITE, mode)` by the caller, then closed: the entry
    /// outlives every process, holding the conversation.
    Lasting(u32),
}

impl Posting {
    /// lib9p's `postfd`: `create(OWRITE|ORCLOSE|OCEXEC, 0600)`.
    pub const LIB9P: Posting = Posting::Held(0o600);

    pub fn mode(self) -> u32 {
        match self {
            Posting::Held(mode) | Posting::Lasting(mode) => mode,
        }
    }
}

impl Default for Posting {
    fn default() -> Posting {
        Posting::LIB9P
    }
}

/// What the serving child was told: the entry it holds, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    pub srvname: Option<String>,
    pub mode: u32,
}

impl Default for Child {
    fn default() -> Child {
        Child { srvname: None, mode: Posting::LIB9P.mode() }
    }
}

impl Child {
    /// The child holding `srvname`'s entry under `posting`, or none when
    /// the posting is the caller's.
    pub fn for_post(srvname: Option<&str>, posting: Posting) -> Child {
        match (srvname, posting) {
            (Some(name), Posting::Held(mode)) => Child { srvname: Some(name.to_string()), mode },
            _ => Child::default(),
        }
    }

    /// The marker argument that starts this child.
    pub fn marker(&self) -> String {
        match &self.srvname {
            Some(name) => format!("{CHILD}={:o}/{name}", self.mode),
            None => CHILD.to_string(),
        }
    }
}

/// Splits the child's marker off `args`: `Some` when this process is the
/// serving child, with the program's own arguments after it.
pub fn split_child(args: &[String]) -> (Option<Child>, &[String]) {
    let Some((first, rest)) = args.split_first() else { return (None, args) };
    if first == CHILD {
        return (Some(Child::default()), rest);
    }
    let held = first.strip_prefix(CHILD).and_then(|r| r.strip_prefix('=')).and_then(|r| {
        let (mode, name) = r.split_once('/')?;
        let mode = u32::from_str_radix(mode, 8).ok()?;
        (!name.is_empty()).then(|| Child { srvname: Some(name.to_string()), mode })
    });
    match held {
        Some(child) => (Some(child), rest),
        None => (None, args),
    }
}

/// This image's own path: `argv[0]` when it is a path, `/bin/<name>` when
/// the shell ran it by name.
pub fn self_program() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.components().count() == 1 { Ok(Path::new("/bin").join(exe)) } else { Ok(exe) }
}

/// The re-exec prefix for a multi-call image: `[tool]` when the image was
/// not run by the tool's own name (`nettools cs …`), none when it was
/// (`/bin/ndb/cs`, `hcs`).  `canonical` maps a program name to its tool.
pub fn leading(exe: &Path, tool: &str, canonical: fn(&str) -> Option<&str>) -> Vec<String> {
    let base = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if canonical(base) == Some(tool) { Vec::new() } else { vec![tool.to_string()] }
}

/// Starts `program` with `args`, the conversation `conn` on its standard
/// input, and `posted`, the end it is to post, on its standard output (or
/// nothing there).  On r9 the child is forked under `RFNAMEG|RFNOTEG`, so
/// it outlives the caller and keeps the caller's name space as it stood.
pub fn spawn_server<I, S>(
    program: &Path,
    args: I,
    conn: OwnedFd,
    posted: Option<OwnedFd>,
) -> io::Result<Process>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let stdout = match posted {
        Some(end) => Stdio::from(File::from(end)),
        None => Stdio::null(),
    };
    Command::new(program).args(args).stdin(Stdio::from(File::from(conn))).stdout(stdout).spawn()
}

/// Polls `done` until it holds; false once `gone` says the server went.
pub fn wait_until(
    mut done: impl FnMut() -> bool,
    mut gone: impl FnMut() -> bool,
    mut pause: impl FnMut(),
) -> bool {
    loop {
        if done() {
            return true;
        }
        if gone() {
            return done();
        }
        pause();
    }
}

/// Waits until `srv` exists, failing once `child` has gone first.
pub fn wait_for_posting(srv: &Path, child: &mut Process) -> Result<(), String> {
    let posted = wait_until(
        || srv.exists(),
        || !matches!(child.try_wait(), Ok(None)),
        || std::thread::sleep(Duration::from_millis(10)),
    );
    if posted { Ok(()) } else { Err(format!("post {}: the server exited first", srv.display())) }
}

/// `/srv/<name>` for a name that is one component.
pub fn srv_path(name: &str) -> io::Result<PathBuf> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a service's name is one component under /srv",
        ));
    }
    Ok(Path::new("/srv").join(name))
}

/// Posts `fd` as `/srv/<name>` under `posting`.  A held posting's file is
/// returned, and the entry goes when it is dropped; a lasting one is
/// closed here and stays.
pub fn post(name: &str, fd: BorrowedFd<'_>, posting: Posting) -> io::Result<Option<File>> {
    post_at(&srv_path(name)?, fd, posting)
}

/// [`post`] at a path the caller names (srv(1)'s `/srv/…` or `#s/…`).
#[cfg(target_os = "r9")]
pub fn post_at(path: &Path, fd: BorrowedFd<'_>, posting: Posting) -> io::Result<Option<File>> {
    use std::io::Write as _;
    use std::os::fd::AsRawFd;
    use std::os::r9::fs::OpenOptionsExt;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(posting.mode());
    if let Posting::Held(_) = posting {
        options.remove_on_close(true).close_on_exec(true);
    }
    let mut file = options.open(path)?;
    write!(file, "{}", fd.as_raw_fd())?;
    Ok(match posting {
        Posting::Held(_) => Some(file),
        Posting::Lasting(_) => None,
    })
}

#[cfg(not(target_os = "r9"))]
pub fn post_at(_path: &Path, _fd: BorrowedFd<'_>, _posting: Posting) -> io::Result<Option<File>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "/srv posting is an r9 target's"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn the_child_marker_round_trips() {
        let child = Child::for_post(Some("cs"), Posting::Held(0o666));
        assert_eq!(child.marker(), "--child=666/cs");
        let argv = [vec![child.marker()], args(&["-f", "db"])].concat();
        let (found, rest) = split_child(&argv);
        assert_eq!(found, Some(child));
        assert_eq!(rest, args(&["-f", "db"]));
        let lib9p = Child::for_post(Some("webfs"), Posting::LIB9P);
        assert_eq!(split_child(&[lib9p.marker()]).0, Some(lib9p));
        let argv = [vec![Child::default().marker()], args(&["x"])].concat();
        let (found, rest) = split_child(&argv);
        assert_eq!(found, Some(Child::default()));
        assert_eq!(rest, args(&["x"]));
        let argv = args(&["-f", "db"]);
        assert_eq!(split_child(&argv), (None, &argv[..]));
        for bad in ["--child=", "--child=666/", "--child=9/x", "--child=x", "--childish"] {
            assert_eq!(split_child(&args(&[bad])).0, None, "{bad}");
        }
        assert_eq!(split_child(&[]).0, None);
    }

    #[test]
    fn a_lasting_posting_is_the_callers_and_the_child_holds_none() {
        assert_eq!(Child::for_post(Some("dns"), Posting::Lasting(0o666)), Child::default());
        assert_eq!(Child::for_post(None, Posting::LIB9P), Child::default());
    }

    #[test]
    fn a_multi_call_image_names_its_tool_unless_run_by_it() {
        let canonical: fn(&str) -> Option<&str> = |name| match name {
            "cs" | "hcs" => Some("cs"),
            _ => None,
        };
        assert!(leading(Path::new("/bin/ndb/cs"), "cs", canonical).is_empty());
        assert!(leading(Path::new("/amd64/bin/hcs"), "cs", canonical).is_empty());
        assert_eq!(leading(Path::new("/bin/nettools"), "cs", canonical), ["cs"]);
    }

    #[test]
    fn waiting_ends_at_the_posting_or_the_servers_exit() {
        let mut polls = 0;
        let posted = wait_until(
            || {
                polls += 1;
                polls == 3
            },
            || false,
            || {},
        );
        assert!(posted);
        assert!(!wait_until(|| false, || true, || {}));
    }

    #[test]
    fn the_child_reads_the_conversation_and_writes_the_posted_end() {
        let (server, mut client) = std::io::pipe().unwrap();
        let (mut reader, posted) = std::io::pipe().unwrap();
        let script = "read line; test \"$line\" = ping && echo pong";
        let mut child = spawn_server(
            Path::new("/bin/sh"),
            ["-c", script],
            OwnedFd::from(server),
            Some(OwnedFd::from(posted)),
        )
        .unwrap();
        client.write_all(b"ping\n").unwrap();
        drop(client);
        assert!(child.wait().unwrap().success());
        let mut out = String::new();
        io::Read::read_to_string(&mut reader, &mut out).unwrap();
        assert_eq!(out, "pong\n");
    }

    #[test]
    fn a_child_gone_before_posting_is_an_error() {
        let (server, _client) = std::io::pipe().unwrap();
        let mut child =
            spawn_server(Path::new("/bin/sh"), ["-c", "exit 3"], OwnedFd::from(server), None)
                .unwrap();
        let dir = std::env::temp_dir().join(format!("r9-9p-post-{}", std::process::id()));
        assert!(wait_for_posting(&dir.join("never"), &mut child).is_err());
    }

    #[test]
    fn a_relative_program_is_looked_for_in_bin() {
        assert!(self_program().unwrap().components().count() > 1);
    }

    #[test]
    fn a_service_name_is_one_component() {
        assert_eq!(srv_path("cs").unwrap(), Path::new("/srv/cs"));
        for bad in ["", ".", "..", "a/b"] {
            assert!(srv_path(bad).is_err(), "{bad}");
        }
    }
}
