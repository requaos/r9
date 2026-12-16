//! lib9p's `postmountsrv` fork (post.c, rfork.c), done without `fork`: the
//! caller runs its own image again as the serving child and exits once it
//! has mounted, or once the child has posted.
//!
//! The child reads and writes the conversation on its standard input.
//! When it is to post `/srv/<name>`, its standard output is the client end,
//! which it posts with `std::os::r9::post_service`.  That posting is
//! remove-on-close, as the donor's `postfd`, so the entry lasts while the
//! server runs, because the server holds it.  A program whose posting must
//! outlive its poster, such as `srv(1)` or boot, writes its own entry
//! without ORCLOSE, as the donor's do.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The serving child's first argument: this image run again, as the
/// donor's forked child.
pub const CHILD: &str = "--child";

/// This image's own path: `argv[0]` when it is a path, `/bin/<name>` when
/// the shell ran it by name.
pub fn self_program() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.components().count() == 1 { Ok(Path::new("/bin").join(exe)) } else { Ok(exe) }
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
) -> io::Result<Child>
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

/// Waits until `posted` holds, failing once `exited` does first.
pub fn wait_posted(
    mut posted: impl FnMut() -> bool,
    mut exited: impl FnMut() -> bool,
    mut pause: impl FnMut(),
) -> Result<(), String> {
    loop {
        if posted() {
            return Ok(());
        }
        if exited() {
            return Err("the server exited before posting".into());
        }
        pause();
    }
}

/// Waits until `srv` exists or `child` has gone.
pub fn wait_for_posting(srv: &Path, child: &mut Child) -> Result<(), String> {
    wait_posted(
        || srv.exists(),
        || !matches!(child.try_wait(), Ok(None)),
        || std::thread::sleep(Duration::from_millis(10)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn the_caller_waits_for_the_posting_or_the_child() {
        let mut polls = 0;
        let posted = wait_posted(
            || {
                polls += 1;
                polls == 3
            },
            || false,
            || {},
        );
        assert!(posted.is_ok());
        assert!(wait_posted(|| false, || true, || {}).is_err());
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
}
