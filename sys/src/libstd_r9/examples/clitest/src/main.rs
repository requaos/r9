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
//! The bind leg runs the image's `/bin/bind` as a child, never
//! `std::process::Command`'s spawn: the command and its stdio pipes are
//! built before the fork, the child calls `CommandExt::exec` (replacing
//! its image, the kernel's reason on failure), the parent waits with
//! `std::os::r9::wait` and reads the pipes.  The child shares this
//! program's private name space — `fork` copies nothing of the kind — so
//! each bind lands where this program's checks look.
//!
//! The nine checks, in order, as the shell's own bind would be used:
//! `-c` with the default replace, a bare replace, `-a`, `-b`, the
//! after/before usage refusal, the three failure wordings and `-q`'s
//! silent success.  The `-c` check comes first because a replace would
//! discard the union the later checks build.  Then the leg's names leave
//! by `std::os::r9::unmount` in reverse — the donor's `unmount` tool is
//! staged nowhere, so the std call is where its semantics are proven.

use std::io::{self, Read, Write};
use std::os::r9::process::CommandExt;
use std::os::r9::{Rfork, exit, fork, rfork_self, unmount, wait};
use std::path::Path;
use std::process::{Command, Stdio};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The donor's usage line: what `bind -a -b x y` must print.
const USAGE: &str = "usage: bind [-q] [-b|-a|-c|-bc|-ac] new old";

/// What one `/bin/bind` run said.
struct Ran {
    /// Its standard output.
    out: String,
    /// Its standard error.
    err: String,
    /// Its exit message, `exits(2)`'s — empty for success, `usage` or
    /// `bind` for a refusal.
    status: Vec<u8>,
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

/// `/bin/bind` with `args`, in this program's name space: the pipes and
/// the command are built before the fork, the child execs, the parent
/// waits and reads.
fn run_bind(args: &[&str]) -> Result<Ran, String> {
    let (mut out, out_end) = said(io::pipe())?;
    let (mut err, err_end) = said(io::pipe())?;
    let mut command = Command::new("/bin/bind");
    // The child's stdin is this process's — never /dev/null: by the second
    // check the private /dev is the environment device, and the std's null
    // stream would try to open a name that is not there.
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::from(out_end))
        .stderr(Stdio::from(err_end));
    // SAFETY: this program has one thread — nothing has made one — and the
    // child touches nothing of the parent's before it execs: its command
    // and the pipe ends are its own copies.
    let child = said(unsafe {
        fork(move || {
            let error = command.exec();
            let _ = write!(io::stderr(), "clitest: exec /bin/bind: {error}\n");
            exit(b"exec")
        })
    })?;
    let mut out_text = String::new();
    let mut err_text = String::new();
    said(out.read_to_string(&mut out_text))?;
    said(err.read_to_string(&mut err_text))?;
    let gone = said(wait())?.ok_or("the child is not waitable")?;
    want(gone.pid() == child, format!("wait gave pid {}, the fork {}", gone.pid(), child))?;
    Ok(Ran { out: out_text, err: err_text, status: gone.message().to_vec() })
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

/// The leg's names leave by name in reverse — `#c`, `#d`, then `#e` at
/// `/dev` — the donor's `unmount` semantics, proven through the std.
fn leave_by_name() -> R {
    for name in ["#c", "#d", "#e"] {
        said(unmount(Some(Path::new(name)), Path::new("/dev")))
            .map_err(|why| format!("unmount {name} from /dev: {why}"))?;
    }
    Ok(())
}

fn main() {
    if let Err(why) = rfork_self(Rfork::RFNAMEG) {
        println!("clitest: FAIL private-namespace: {why}");
        exit(b"clitest");
    }
    println!("clitest: the bind leg in a private name space");
    let checks: [(&str, fn() -> R); 9] = [
        ("bind-c-default-replace", bind_c_default_replaces_dev),
        ("bind-replace-after-c", bind_replaces_dev_again),
        ("bind-a-after-replace", bind_a_after_union),
        ("bind-b-before-union", bind_b_before_union),
        ("bind-a-b-usage", bind_after_and_before_is_usage),
        ("bind-missing-new-wording", bind_missing_new_wording),
        ("bind-missing-old-wording", bind_missing_old_wording),
        ("bind-file-target-wording", bind_file_target_wording),
        ("bind-q-silent", bind_q_silent),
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
    println!("clitest: PASS {} checks", checks.len());
}
