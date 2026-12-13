//! `smokeinit` — the aarch64 smoke initrd's `/init`.
//!
//! The Rust port of Harvey's `build/aarch64/init.c`: print the alive
//! marker, bind `#p` at `/proc`, spawn the five probes, post the note to
//! `/smokenote` through `/proc/<pid>/note`, and reap every exit record.
//! The markers and the failure statuses are the donor's, verbatim.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

/// One staged probe and the label the donor's failure lines name it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child {
    pub label: &'static str,
    pub path: &'static str,
}

/// The five children, in the donor's order.
pub const CHILDREN: [Child; 5] = [
    Child { label: "A", path: "/hello" },
    Child { label: "B", path: "/smokefork" },
    Child { label: "C", path: "/smokenote" },
    Child { label: "D", path: "/stacksmoke" },
    Child { label: "E", path: "/smokesleep" },
];

/// The donor's ordering spin: long enough for `/smokenote`'s notify to be
/// installed, and the preemption window the smoke gate counts.
pub const SPIN: u64 = 50_000_000;

pub const INIT_ALIVE: &str = "init: r9 EL0 alive";
pub const SMOKE_COMPLETE: &str = "init: smoke complete";

pub const BIND_FAIL: &str = "bind-fail";
pub const RFORK_FAIL: &str = "rfork-fail";
pub const EXEC_FAIL: &str = "exec-fail";
pub const POSTNOTE_FAIL: &str = "postnote-fail";
pub const AWAIT_FAIL: &str = "await-fail";

/// The status message a failed harness run exits with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    status: &'static str,
}

impl Failure {
    pub const fn new(status: &'static str) -> Self {
        Self { status }
    }

    pub const fn status(self) -> &'static str {
        self.status
    }
}

pub fn bind_failed_line(error: &str) -> String {
    format!("init: bind #p failed: {error}")
}

pub fn rfork_failed_line(label: &str, error: &str) -> String {
    format!("init: rfork {label} failed: {error}")
}

pub fn exec_returned_line(label: &str) -> String {
    format!("init: child {label} exec returned")
}

pub fn postnote_failed_line(error: &str) -> String {
    format!("init: postnote failed: {error}")
}

pub fn await_failed_line(error: &str) -> String {
    format!("init: await failed: {error}")
}

/// `await(2)`'s record as the donor's `print("init: reaped %s")` showed it:
/// empty for the code 0, the decimal for another code, the words for a
/// message that is no code.
pub fn reaped_line(code: Option<i32>, display: &str) -> String {
    match code {
        Some(0) => "init: reaped ".to_string(),
        Some(code) => format!("init: reaped {code}"),
        None => {
            let message = display.strip_prefix("exit message: ").unwrap_or(display);
            format!("init: reaped {message}")
        }
    }
}

/// The smoke harness, as `/init` runs it.  A failure's line is written
/// before its status is returned for the caller to exit with.
#[cfg(target_os = "r9")]
pub fn run(out: &mut dyn std::io::Write) -> Result<(), Failure> {
    use std::fs::OpenOptions;
    use std::io::Write as _;
    use std::os::r9::{MountFlags, bind};
    use std::path::Path;
    use std::process::{Command, Stdio};

    let _ = writeln!(out, "{INIT_ALIVE}");

    if let Err(error) = bind(Path::new("#p"), Path::new("/proc"), MountFlags::MREPL) {
        let _ = writeln!(out, "{}", bind_failed_line(&error.to_string()));
        return Err(Failure::new(BIND_FAIL));
    }

    let mut kids = Vec::with_capacity(CHILDREN.len());
    for child in CHILDREN {
        let mut command = Command::new(child.path);
        // Inherit every stream: the smoke image has no `/dev/null`, and a
        // child's markers must reach the console.
        command.stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
        match command.spawn() {
            Ok(kid) => kids.push((child, Some(kid))),
            Err(error) => {
                let text = error.to_string();
                if text.starts_with("rfork:") {
                    let _ = writeln!(out, "{}", rfork_failed_line(child.label, &text));
                    return Err(Failure::new(RFORK_FAIL));
                }
                // The donor's child prints this after a failed exec and
                // exits; the init goes on and reaps the record.
                let _ = writeln!(out, "{}", exec_returned_line(child.label));
                kids.push((child, None));
            }
        }
    }

    let mut spin = 0u64;
    for value in 0..SPIN {
        spin = spin.wrapping_add(std::hint::black_box(value));
    }
    std::hint::black_box(spin);

    let note_pid = kids.get(2).and_then(|(_, kid)| kid.as_ref()).map(|kid| kid.id());
    if let Some(pid) = note_pid {
        let path = format!("/proc/{pid}/note");
        let posted = OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut note| note.write_all(b"smoke"));
        if let Err(error) = posted {
            let _ = writeln!(out, "{}", postnote_failed_line(&error.to_string()));
            return Err(Failure::new(POSTNOTE_FAIL));
        }
    }

    for (_child, kid) in &mut kids {
        match kid {
            Some(kid) => match kid.wait() {
                Ok(status) => {
                    let _ = writeln!(out, "{}", reaped_line(status.code(), &status.to_string()));
                }
                Err(error) => {
                    let _ = writeln!(out, "{}", await_failed_line(&error.to_string()));
                    return Err(Failure::new(AWAIT_FAIL));
                }
            },
            // The failed-exec child's record, as the donor's await saw it.
            None => {
                let _ = writeln!(out, "{}", reaped_line(None, EXEC_FAIL));
            }
        }
    }

    let _ = writeln!(out, "{SMOKE_COMPLETE}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_markers_are_the_donors() {
        assert_eq!(INIT_ALIVE, "init: r9 EL0 alive");
        assert_eq!(SMOKE_COMPLETE, "init: smoke complete");
        assert_eq!(BIND_FAIL, "bind-fail");
        assert_eq!(RFORK_FAIL, "rfork-fail");
        assert_eq!(EXEC_FAIL, "exec-fail");
        assert_eq!(POSTNOTE_FAIL, "postnote-fail");
        assert_eq!(AWAIT_FAIL, "await-fail");
        assert_eq!(
            CHILDREN.map(|child| child.path),
            ["/hello", "/smokefork", "/smokenote", "/stacksmoke", "/smokesleep"]
        );
        assert_eq!(CHILDREN.map(|child| child.label), ["A", "B", "C", "D", "E"]);
        assert_eq!(SPIN, 50_000_000);
    }

    #[test]
    fn the_failure_lines_are_the_donors() {
        assert_eq!(bind_failed_line("does not exist"), "init: bind #p failed: does not exist");
        assert_eq!(rfork_failed_line("A", "no more procs"), "init: rfork A failed: no more procs");
        assert_eq!(exec_returned_line("C"), "init: child C exec returned");
        assert_eq!(
            postnote_failed_line("no such process"),
            "init: postnote failed: no such process"
        );
        assert_eq!(await_failed_line("no children"), "init: await failed: no children");
    }

    #[test]
    fn a_reaped_line_is_the_raw_status_the_donor_printed() {
        assert_eq!(reaped_line(Some(0), "exit status: 0"), "init: reaped ");
        assert_eq!(reaped_line(Some(3), "exit status: 3"), "init: reaped 3");
        assert_eq!(reaped_line(None, "exit message: interrupted"), "init: reaped interrupted");
        assert_eq!(reaped_line(None, "exec-fail"), "init: reaped exec-fail");
    }
}
