//! `bind`'s core — Plan 9's name-space bind (`bind(1)`; Harvey's
//! `sys/src/cmd/bind.c` is the C it replaces), in the pure-core shape:
//! the donor's option letters, its two-operand rule, its usage line and
//! its three-way failure wording, over a [`Sys`] the shell gives it.
//! `src/main.rs` is the shell that answers the trait with
//! `std::os::r9::bind` and `std::fs::metadata`; the host's unit tests
//! below answer it with a mock (`cargo xtask test-user`), and
//! `cargo xtask std` builds the same core for r9.
//!
//! The donor's rules, rule for rule:
//!
//! * `-a` sets `MAFTER`, `-b` sets `MBEFORE`, `-c` sets `MCREATE` and
//!   `-q` sets quiet; `ARGBEGIN` takes them clustered (`-bc`, `-ac`),
//!   and a letter it does not know is the usage;
//! * exactly two operands are required, and not both `MAFTER` and
//!   `MBEFORE`: anything else is the usage line, with the status
//!   `usage` — the tool's check fires before the kernel's `bind: bad
//!   flags`;
//! * a failed bind is silent and successful under `-q`; otherwise the
//!   donor tries to say which name was at fault: `new` that is not there
//!   is `bind: NEW: ERRSTR`, else `old` that is not there is `bind: OLD:
//!   ERRSTR`, else `bind NEW OLD: ERRSTR`, and the status is `bind`;
//! * a successful bind prints nothing and the status is empty.
//!
//! The names are bytes (`OsStr`): a command line that is not UTF-8
//! reaches the kernel unchanged and is said back as it came.

use std::ffi::{OsStr, OsString};
use std::io::Write;

use r9_cmdlib::OsArgParser;

/// The donor's usage line, to the byte: what `bind.c`'s `usage()` prints
/// on the error stream before `exits("usage")`.
pub const USAGE: &str = "usage: bind [-q] [-b|-a|-c|-bc|-ac] new old\n";

/// The bind flags of the command line, before the kernel's `MountFlags`:
/// `-b` before, `-a` after, `-c` create.  A word with none is `MREPL` —
/// the new name takes the old one's place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// `-b`: what is bound goes before what was there.
    pub before: bool,
    /// `-a`: what is bound goes after what was there.
    pub after: bool,
    /// `-c`: a create in a union reaches what is bound.
    pub create: bool,
}

/// The process's status, the donor's `exits`: empty for success, the
/// word `usage` for the usage line, `bind` for a failed bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The bind was made (or `-q` swallowed its failure).
    Ok,
    /// The command line was refused; the usage line is on the error
    /// stream.
    Usage,
    /// The kernel refused the bind; the donor's three-way wording is on
    /// the error stream.
    Bind,
}

impl Status {
    /// The status as `exits(2)` takes it: the donor's word, or nothing.
    pub fn message(self) -> &'static [u8] {
        match self {
            Status::Ok => b"",
            Status::Usage => b"usage",
            Status::Bind => b"bind",
        }
    }
}

/// The shell's part: the kernel's bind and the donor's `access(name, 0)`.
pub trait Sys {
    /// `bind(2)` of `new` onto `old` under `flags`; the kernel's reason
    /// on failure.
    fn bind(&mut self, new: &OsStr, old: &OsStr, flags: Flags) -> Result<(), String>;

    /// `access(name, 0)`: whether the name resolves in the process's name
    /// space.
    fn exists(&mut self, name: &OsStr) -> bool;
}

/// The usage line and its status.
fn usage<E: Write>(err: &mut E) -> Status {
    let _ = err.write_all(USAGE.as_bytes());
    Status::Usage
}

/// The donor's `fprint(2, "%s%s: %r\n", prefix, name)`: a prefix, the
/// name's own bytes, a colon and the kernel's reason.
fn names<E: Write>(err: &mut E, prefix: &[u8], name: &OsStr, why: &str) {
    let _ = err.write_all(prefix);
    let _ = err.write_all(name.as_encoded_bytes());
    let _ = err.write_all(b": ");
    let _ = err.write_all(why.as_bytes());
    let _ = err.write_all(b"\n");
}

/// `bind` over a command line (its program's name left off): the options
/// from `ARGBEGIN`, the two operands through `sys`, and the donor's
/// status — which the shell exits with.
pub fn run<S: Sys, E: Write>(args: &[OsString], sys: &mut S, err: &mut E) -> Status {
    let mut flags = Flags::default();
    let mut quiet = false;
    let mut parser = OsArgParser::new(args);
    while let Some(letter) = parser.next_flag() {
        match letter {
            b'a' => flags.after = true,
            b'b' => flags.before = true,
            b'c' => flags.create = true,
            b'q' => quiet = true,
            _ => return usage(err),
        }
    }
    let operands = parser.operands();
    if operands.len() != 2 || (flags.after && flags.before) {
        return usage(err);
    }
    let (new, old) = (&operands[0], &operands[1]);
    let Err(why) = sys.bind(new, old, flags) else {
        return Status::Ok;
    };
    // The donor's `if(qflag) exits(0)`: a failed bind is a quiet success.
    if quiet {
        return Status::Ok;
    }
    if !sys.exists(new) {
        names(err, b"bind: ", new, &why);
    } else if !sys.exists(old) {
        names(err, b"bind: ", old, &why);
    } else {
        let _ = err.write_all(b"bind ");
        let _ = err.write_all(new.as_encoded_bytes());
        let _ = err.write_all(b" ");
        let _ = err.write_all(old.as_encoded_bytes());
        let _ = err.write_all(b": ");
        let _ = err.write_all(why.as_bytes());
        let _ = err.write_all(b"\n");
    }
    Status::Bind
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    /// A `Sys` that remembers what it was asked and answers as told.
    #[derive(Default)]
    struct Mock {
        /// What the bind answers: `None` is success.
        refusal: Option<&'static str>,
        /// The names that resolve to `exists`.
        here: Vec<&'static str>,
        /// Every bind the core made: the two names and the flags.
        bound: Vec<(Vec<u8>, Vec<u8>, Flags)>,
    }

    impl Sys for Mock {
        fn bind(&mut self, new: &OsStr, old: &OsStr, flags: Flags) -> Result<(), String> {
            self.bound.push((
                new.as_encoded_bytes().to_vec(),
                old.as_encoded_bytes().to_vec(),
                flags,
            ));
            match self.refusal {
                Some(why) => Err(why.to_string()),
                None => Ok(()),
            }
        }

        fn exists(&mut self, name: &OsStr) -> bool {
            self.here.iter().any(|here| name.as_encoded_bytes() == here.as_bytes())
        }
    }

    /// The core over `args` with `sys`, and what it said on the error
    /// stream.
    fn run(args: &[&str], sys: &mut Mock) -> (Status, String) {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut err = Vec::new();
        let status = super::run(&args, sys, &mut err);
        (status, String::from_utf8(err).expect("the wording is text"))
    }

    /// A mock that succeeds, with both names there.
    fn succeeding() -> Mock {
        Mock { refusal: None, here: vec!["#e", "/dev"], bound: Vec::new() }
    }

    /// Every single letter is its flag, and `-q` reaches none of them.
    #[test]
    fn every_single_letter_is_its_flag() {
        let mut sys = succeeding();
        assert_eq!(run(&["-a", "#e", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(b"#e".to_vec(), b"/dev".to_vec(), Flags { after: true, ..Flags::default() })]
        );

        let mut sys = succeeding();
        assert_eq!(run(&["-b", "#c", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(b"#c".to_vec(), b"/dev".to_vec(), Flags { before: true, ..Flags::default() })]
        );

        let mut sys = succeeding();
        assert_eq!(run(&["-c", "#e", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(b"#e".to_vec(), b"/dev".to_vec(), Flags { create: true, ..Flags::default() })]
        );

        let mut sys = succeeding();
        assert_eq!(run(&["-q", "#e", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(sys.bound, [(b"#e".to_vec(), b"/dev".to_vec(), Flags::default())]);
    }

    /// `ARGBEGIN` takes the letters clustered, in the order written, and
    /// `-q` rides with them.
    #[test]
    fn clustered_letters_are_every_letter() {
        let mut sys = succeeding();
        assert_eq!(run(&["-bc", "#c", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(
                b"#c".to_vec(),
                b"/dev".to_vec(),
                Flags { before: true, create: true, after: false }
            )]
        );

        let mut sys = succeeding();
        assert_eq!(run(&["-ac", "#e", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(
                b"#e".to_vec(),
                b"/dev".to_vec(),
                Flags { after: true, create: true, before: false }
            )]
        );

        let mut sys = succeeding();
        assert_eq!(run(&["-qbc", "#c", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(
                b"#c".to_vec(),
                b"/dev".to_vec(),
                Flags { before: true, create: true, after: false }
            )]
        );
    }

    /// The donor's arity: exactly two operands, or the usage line.
    #[test]
    fn exactly_two_operands_are_required() {
        for args in [&[][..], &["#e"][..], &["#e", "/dev", "third"][..]] {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
            assert!(sys.bound.is_empty(), "{args:?}: nothing was bound");
        }
    }

    /// After and before together are the usage — the tool's check fires
    /// before the kernel's `bind: bad flags`.
    #[test]
    fn after_and_before_together_are_the_usage() {
        for args in [&["-a", "-b", "x", "y"][..], &["-ab", "x", "y"][..], &["-ba", "x", "y"][..]] {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
            assert!(sys.bound.is_empty(), "{args:?}: the kernel was not asked");
        }
    }

    /// A letter the donor does not know is the usage, wherever it stands.
    #[test]
    fn an_unknown_letter_is_the_usage() {
        for args in [&["-x", "x", "y"][..], &["-ax", "x", "y"][..], &["-qx", "x", "y"][..]] {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
        }
    }

    /// The usage line is the donor's, to the byte, and its status is
    /// `usage`.
    #[test]
    fn the_usage_line_is_the_donors() {
        assert_eq!(USAGE.len(), 44);
        assert!(USAGE.starts_with("usage"));
        assert!(USAGE.ends_with("new old\n"));
        assert_eq!(USAGE.chars().filter(|&c| c == '\n').count(), 1);

        let mut sys = succeeding();
        let (status, said) = run(&[], &mut sys);
        assert_eq!(status, Status::Usage);
        assert_eq!(status.message(), b"usage");
        assert_eq!(said.as_bytes(), USAGE.as_bytes());
    }

    /// A failed bind whose `new` is not there names `new`.
    #[test]
    fn a_missing_new_is_named_first() {
        let mut sys = Mock {
            refusal: Some("'/no/such' does not exist"),
            here: vec!["/dev"],
            bound: Vec::new(),
        };
        let (status, said) = run(&["/no/such", "/dev"], &mut sys);
        assert_eq!(status, Status::Bind);
        assert_eq!(status.message(), b"bind");
        assert_eq!(said, "bind: /no/such: '/no/such' does not exist\n");
    }

    /// With `new` there and `old` not, the wording names `old`.
    #[test]
    fn a_missing_old_is_named_second() {
        let mut sys =
            Mock { refusal: Some("'/vault' does not exist"), here: vec!["#e"], bound: Vec::new() };
        let (status, said) = run(&["#e", "/vault"], &mut sys);
        assert_eq!(status, Status::Bind);
        assert_eq!(said, "bind: /vault: '/vault' does not exist\n");
    }

    /// With both names there, the wording names both and the kernel's
    /// reason — the donor's third form, with no colon after `bind`.
    #[test]
    fn both_names_are_named_when_both_are_there() {
        let mut sys = Mock {
            refusal: Some("bind: bad directory"),
            here: vec!["#e", "/dev/cons"],
            bound: Vec::new(),
        };
        let (status, said) = run(&["#e", "/dev/cons"], &mut sys);
        assert_eq!(status, Status::Bind);
        assert_eq!(said, "bind #e /dev/cons: bind: bad directory\n");
    }

    /// `-q` swallows a failed bind: nothing is said and the status is
    /// empty.
    #[test]
    fn quiet_swallows_a_failure() {
        let mut sys = Mock {
            refusal: Some("'/no/such' does not exist"),
            here: vec!["/dev"],
            bound: Vec::new(),
        };
        let (status, said) = run(&["-q", "/no/such", "/dev"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(said, "");
        assert_eq!(status.message(), b"");
    }

    /// A successful bind says nothing and leaves the empty status.
    #[test]
    fn success_is_silent_and_empty() {
        let mut sys = succeeding();
        let (status, said) = run(&["#e", "/dev"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(status.message(), b"");
        assert_eq!(said, "");
        assert_eq!(sys.bound.len(), 1);
    }

    /// The names are bytes: a command line that is not UTF-8 reaches the
    /// kernel unchanged and is said back as it came.
    #[test]
    fn names_are_bytes_not_utf8() {
        let new = OsString::from_vec(b"/n\xffw".to_vec());
        let old = OsString::from_vec(b"/d\xfev".to_vec());
        let mut sys = Mock { refusal: None, here: Vec::new(), bound: Vec::new() };
        let mut err = Vec::new();
        let status = super::run(&[new.clone(), old.clone()], &mut sys, &mut err);
        assert_eq!(status, Status::Ok);
        assert_eq!(sys.bound, [(b"/n\xffw".to_vec(), b"/d\xfev".to_vec(), Flags::default())]);

        let mut sys =
            Mock { refusal: Some("does not exist"), here: vec!["/dev"], bound: Vec::new() };
        let mut err = Vec::new();
        let status = super::run(&[new, old], &mut sys, &mut err);
        assert_eq!(status, Status::Bind);
        assert_eq!(err, b"bind: /n\xffw: does not exist\n");
    }

    /// The operands are read only after the options end; a `--` is not an
    /// operand and a lone `-` is one.
    #[test]
    fn the_operands_are_what_the_options_leave() {
        let mut sys = succeeding();
        assert_eq!(run(&["--", "#e", "/dev"], &mut sys).0, Status::Ok);
        assert_eq!(
            sys.bound,
            [(b"#e".to_vec(), b"/dev".to_vec(), Flags::default())],
            "`--` ended the options"
        );

        let mut sys = succeeding();
        let (status, said) = run(&["#e", "/dev", "-a"], &mut sys);
        assert_eq!(status, Status::Usage, "a third operand is one, whatever it looks like");
        assert_eq!(said, USAGE);
    }
}
