//! `mount`'s core — Plan 9's mount (`mount(1)`; Harvey's
//! `sys/src/cmd/mount.c` is the C it replaces), in the pure-core shape:
//! the donor's option letters, its two- and three-operand rule, its usage
//! line, its open and mount wordings and its statuses, over a [`Sys`] the
//! shell answers with `std::os::r9`.  `src/main.rs` is the r9 shell; the
//! host's unit tests below answer the trait with a mock (`cargo xtask
//! test-user`), and `cargo xtask std` builds the same core for r9.
//!
//! The donor's rules, rule for rule:
//!
//! * `-a` sets `MAFTER`, `-b` sets `MBEFORE`, `-c` sets `MCREATE`, `-C`
//!   sets `MCACHE`, `-k` takes a value, `-n` selects no authentication
//!   and `-q` sets quiet; `ARGBEGIN` takes them clustered, and a letter
//!   it does not know — or a `-k` with no value — is the usage;
//! * two operands mount with an empty spec, three with the third as the
//!   spec, anything else is the usage, and so is `-a` with `-b`; the
//!   usage line is the donor's, with the status `usage`;
//! * the service is opened `ORDWR`; a failure is `mount: can't open
//!   SERVICE: ERRSTR` with the status `open`, or silent and successful
//!   under `-q`;
//! * `-n` mounts with no authentication descriptor; a failure is
//!   `mount: mount DIR: ERRSTR` with the status `mount`, or `-q`'s
//!   silence;
//! * without `-n` it is the donor's `amount0`: `fauth(2)`, and when that
//!   gives an auth descriptor, `auth_proxy` with `proto=p9any
//!   role=client` and `-k`'s pattern (a failure is `mount: auth_proxy:
//!   ERRSTR`, and the mount goes on, for the server to judge); then the
//!   mount with that descriptor, or with none when `fauth` failed — the
//!   server needs no authentication.  `-k`'s value goes to `auth_proxy`
//!   alone and is never printed or logged.  r9 has no `fauth` syscall
//!   (`main.rs`), so on r9 every mount is the no-auth one, and a server
//!   that wants authentication refuses the attach in its own words.
//!
//! The names and the spec are bytes (`OsStr`): a command line that is
//! not UTF-8 reaches the kernel unchanged and is said back as it came.

use std::ffi::{OsStr, OsString};
use std::io::Write;

use r9_cmdlib::OsArgParser;

/// The donor's usage line, to the byte: what `mount.c`'s `usage()` prints
/// on the error stream before `exits("usage")`.
pub const USAGE: &str = "usage: mount [-a|-b] [-cnq] [-k keypattern] /srv/service dir [spec]\n";

/// The mount flags of the command line, before the kernel's `MountFlags`:
/// `-b` before, `-a` after, `-c` create, `-C` cache.  A word with none is
/// `MREPL` — the mount takes the old tree's place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// `-a`: what is mounted goes after what was there.
    pub after: bool,
    /// `-b`: what is mounted goes before what was there.
    pub before: bool,
    /// `-c`: a create in the union reaches what is mounted.
    pub create: bool,
    /// `-C`: the mount's cache is kept.
    pub cache: bool,
}

/// The process's status, the donor's `exits`: empty for success, the
/// words `usage`, `open` and `mount` for the three refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The mount was made (or `-q` swallowed its failure).
    Ok,
    /// The command line was refused; the usage line is on the error
    /// stream.
    Usage,
    /// The service could not be opened; the donor's wording is on the
    /// error stream.
    Open,
    /// The mount was refused; the donor's wording is on the error stream.
    Mount,
}

impl Status {
    /// The status as `exits(2)` takes it: the donor's word, or nothing.
    pub fn message(self) -> &'static [u8] {
        match self {
            Status::Ok => b"",
            Status::Usage => b"usage",
            Status::Open => b"open",
            Status::Mount => b"mount",
        }
    }
}

/// The shell's part: the service's open file and the kernel's mount.
pub trait Sys {
    /// The open service's handle: the shell's `std::fs::File`, the mock's
    /// name.
    type Service;
    /// An authentication descriptor `fauth` gave.
    type Auth;

    /// `open(service, ORDWR)`: the service's conversation, or the
    /// kernel's reason.
    fn open_service(&mut self, service: &OsStr) -> Result<Self::Service, String>;

    /// `fauth(2)` on the conversation for `aname`: an auth descriptor, or
    /// why there is none (a server that needs no authentication says so).
    fn fauth(&mut self, service: &Self::Service, aname: &OsStr) -> Result<Self::Auth, String>;

    /// `auth_proxy(afd, amount_getkey, "proto=p9any role=client KEYSPEC")`
    /// through factotum.
    fn auth_proxy(&mut self, auth: &Self::Auth, keyspec: &[u8]) -> Result<(), String>;

    /// `mount(2)` of `service` at `dir`, with the auth descriptor or none
    /// and `aname` as the spec; the kernel's or the server's reason on
    /// failure.
    fn mount(
        &mut self,
        service: &Self::Service,
        auth: Option<&Self::Auth>,
        dir: &OsStr,
        flags: Flags,
        aname: &OsStr,
    ) -> Result<(), String>;

    /// The service's descriptor goes: the donor's `close(afd)`, on the
    /// handle the open made.
    fn close(&mut self, service: Self::Service);
}

/// The usage line and its status.
fn usage<E: Write>(err: &mut E) -> Status {
    let _ = err.write_all(USAGE.as_bytes());
    Status::Usage
}

/// The donor's `fprint(2, "%s%s: %r\n", prefix, name)`: a prefix, the
/// name's own bytes, a colon and the reason.
fn names<E: Write>(err: &mut E, prefix: &[u8], name: &OsStr, why: &str) {
    let _ = err.write_all(prefix);
    let _ = err.write_all(name.as_encoded_bytes());
    let _ = err.write_all(b": ");
    let _ = err.write_all(why.as_bytes());
    let _ = err.write_all(b"\n");
}

/// The donor's `amount0`: authenticate when the server asks for it, then
/// mount with what that gave, or with no auth descriptor.
fn amount0<S: Sys, E: Write>(
    sys: &mut S,
    service: &S::Service,
    dir: &OsStr,
    flags: Flags,
    spec: &OsStr,
    keyspec: &[u8],
    err: &mut E,
) -> Result<(), String> {
    let Ok(auth) = sys.fauth(service, spec) else {
        return sys.mount(service, None, dir, flags, spec);
    };
    if let Err(why) = sys.auth_proxy(&auth, keyspec) {
        let _ = writeln!(err, "mount: auth_proxy: {why}");
    }
    sys.mount(service, Some(&auth), dir, flags, spec)
}

/// `mount` over a command line (its program's name left off): the options
/// from `ARGBEGIN`, the two or three operands through `sys`, and the
/// donor's status — which the shell exits with.
pub fn run<S: Sys, E: Write>(args: &[OsString], sys: &mut S, err: &mut E) -> Status {
    let mut flags = Flags::default();
    let mut quiet = false;
    let mut noauth = false;
    // Never include the key specification in diagnostics.
    let mut keyspec: &[u8] = b"";
    let mut parser = OsArgParser::new(args);
    while let Some(letter) = parser.next_flag() {
        match letter {
            b'a' => flags.after = true,
            b'b' => flags.before = true,
            b'c' => flags.create = true,
            b'C' => flags.cache = true,
            b'k' => match parser.earg() {
                Ok(value) => keyspec = value,
                Err(_) => return usage(err),
            },
            b'n' => noauth = true,
            b'q' => quiet = true,
            _ => return usage(err),
        }
    }
    let operands = parser.operands();
    let (service, dir, spec) = match operands {
        [service, dir] => (service, dir, OsStr::new("")),
        [service, dir, spec] => (service, dir, spec.as_os_str()),
        _ => return usage(err),
    };
    if flags.after && flags.before {
        return usage(err);
    }
    let opened = match sys.open_service(service) {
        Ok(opened) => opened,
        Err(why) => {
            if quiet {
                return Status::Ok;
            }
            names(err, b"mount: can't open ", service, &why);
            return Status::Open;
        }
    };
    let mounted = if noauth {
        sys.mount(&opened, None, dir, flags, spec)
    } else {
        amount0(sys, &opened, dir, flags, spec, keyspec, err)
    };
    sys.close(opened);
    match mounted {
        Ok(()) => Status::Ok,
        Err(why) => {
            if quiet {
                return Status::Ok;
            }
            names(err, b"mount: mount ", dir, &why);
            Status::Mount
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    /// A `Sys` that remembers what it was asked and answers as told.
    #[derive(Default)]
    struct Mock {
        /// What the open answers: `None` is success.
        open_refusal: Option<&'static str>,
        /// What the mount answers: `None` is success.
        mount_refusal: Option<&'static str>,
        /// Every service the core opened.
        opened: Vec<Vec<u8>>,
        /// Every mount the core made: the directory, the flags, the spec.
        mounted: Vec<(Vec<u8>, Flags, Vec<u8>)>,
        /// Every service the core closed.
        closed: Vec<Vec<u8>>,
        /// The server asks for authentication: `fauth` gives a descriptor.
        needs_auth: bool,
        /// What `auth_proxy` answers: `None` is success.
        proxy_refusal: Option<&'static str>,
        /// The key patterns `auth_proxy` was handed.
        proxied: Vec<Vec<u8>>,
        /// Whether each mount carried an auth descriptor.
        with_auth: Vec<bool>,
    }

    impl Sys for Mock {
        type Service = Vec<u8>;
        type Auth = ();

        fn fauth(&mut self, _service: &Vec<u8>, _aname: &OsStr) -> Result<(), String> {
            if self.needs_auth { Ok(()) } else { Err("authentication not required".into()) }
        }

        fn auth_proxy(&mut self, _auth: &(), keyspec: &[u8]) -> Result<(), String> {
            self.proxied.push(keyspec.to_vec());
            match self.proxy_refusal {
                Some(why) => Err(why.to_string()),
                None => Ok(()),
            }
        }

        fn open_service(&mut self, service: &OsStr) -> Result<Vec<u8>, String> {
            match self.open_refusal {
                Some(why) => Err(why.to_string()),
                None => {
                    let name = service.as_encoded_bytes().to_vec();
                    self.opened.push(name.clone());
                    Ok(name)
                }
            }
        }

        fn mount(
            &mut self,
            _service: &Vec<u8>,
            auth: Option<&()>,
            dir: &OsStr,
            flags: Flags,
            aname: &OsStr,
        ) -> Result<(), String> {
            self.with_auth.push(auth.is_some());
            self.mounted.push((
                dir.as_encoded_bytes().to_vec(),
                flags,
                aname.as_encoded_bytes().to_vec(),
            ));
            match self.mount_refusal {
                Some(why) => Err(why.to_string()),
                None => Ok(()),
            }
        }

        fn close(&mut self, service: Vec<u8>) {
            self.closed.push(service);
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

    /// A mock that succeeds, with nothing remembered yet.
    fn succeeding() -> Mock {
        Mock::default()
    }

    /// Every single letter is its flag, and `-n` is the no-auth path that
    /// lets the mount happen.
    #[test]
    fn every_option_is_its_flag() {
        for (args, flags) in [
            (&["-a", "-n", "/srv/service", "/mnt"][..], Flags { after: true, ..Flags::default() }),
            (&["-b", "-n", "/srv/service", "/mnt"][..], Flags { before: true, ..Flags::default() }),
            (&["-c", "-n", "/srv/service", "/mnt"][..], Flags { create: true, ..Flags::default() }),
            (&["-C", "-n", "/srv/service", "/mnt"][..], Flags { cache: true, ..Flags::default() }),
            (&["-n", "/srv/service", "/mnt"][..], Flags::default()),
        ] {
            let mut sys = succeeding();
            assert_eq!(run(args, &mut sys).0, Status::Ok, "{args:?}");
            assert_eq!(sys.mounted.len(), 1, "{args:?}: the mount was made");
            assert_eq!(sys.mounted[0].1, flags, "{args:?}");
        }
    }

    /// `ARGBEGIN` takes the letters clustered, in the order written, and
    /// `-q` rides with them.
    #[test]
    fn clustered_letters_are_every_letter() {
        let mut sys = succeeding();
        assert_eq!(run(&["-cnq", "/srv/service", "/mnt"], &mut sys).0, Status::Ok);
        assert_eq!(sys.mounted[0].1, Flags { create: true, ..Flags::default() });

        let mut sys = succeeding();
        assert_eq!(run(&["-nCq", "/srv/service", "/mnt"], &mut sys).0, Status::Ok);
        assert_eq!(sys.mounted[0].1, Flags { cache: true, ..Flags::default() });
    }

    /// `-k` takes the rest of its argument or the next one; a value may
    /// look like a flag (the C's `EARGF` quirk).
    #[test]
    fn k_takes_a_value_from_its_argument_or_the_next() {
        for args in [
            &["-n", "-k", "proto=p9any", "/srv/service", "/mnt"][..],
            &["-n", "-kproto=p9any", "/srv/service", "/mnt"][..],
        ] {
            let mut sys = succeeding();
            assert_eq!(run(args, &mut sys).0, Status::Ok, "{args:?}");
            assert_eq!(sys.mounted.len(), 1, "{args:?}");
        }

        // `-n` was the key, not a flag: the auth path runs and, with
        // nothing asked, mounts with no descriptor.
        let mut sys = Mock { needs_auth: true, ..Mock::default() };
        let (status, said) = run(&["-k", "-n", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(said, "");
        assert_eq!(sys.proxied, [b"-n".to_vec()]);
        assert_eq!(sys.with_auth, [true]);

        // The last argument is a key with nothing to give: the usage.
        let mut sys = succeeding();
        let (status, said) = run(&["-k"], &mut sys);
        assert_eq!(status, Status::Usage);
        assert_eq!(said, USAGE);
        assert!(sys.opened.is_empty());
    }

    /// The donor's operands: two mean an empty spec, three the third as
    /// the spec.
    #[test]
    fn two_operands_mean_an_empty_spec_and_three_the_third() {
        let mut sys = succeeding();
        assert_eq!(run(&["-n", "/srv/service", "/mnt"], &mut sys).0, Status::Ok);
        assert_eq!(sys.mounted, [(b"/mnt".to_vec(), Flags::default(), b"".to_vec())]);

        let mut sys = succeeding();
        assert_eq!(run(&["-n", "/srv/service", "/mnt", "proto=p9any"], &mut sys).0, Status::Ok);
        assert_eq!(sys.mounted, [(b"/mnt".to_vec(), Flags::default(), b"proto=p9any".to_vec())]);
    }

    /// Anything but two or three operands is the usage, and the service
    /// is never opened.
    #[test]
    fn other_arities_are_the_usage() {
        for args in
            [&[][..], &["/srv/service"][..], &["/srv/service", "/mnt", "spec", "fourth"][..]]
        {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
            assert!(sys.opened.is_empty(), "{args:?}: the service was not opened");
        }
    }

    /// After and before together are the usage — the tool's check fires
    /// before the kernel's `mount: bad flags`.
    #[test]
    fn after_and_before_together_are_the_usage() {
        for args in [&["-a", "-b", "x", "y"][..], &["-ab", "x", "y"][..], &["-ba", "x", "y"][..]] {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
            assert!(sys.opened.is_empty(), "{args:?}: the kernel was not asked");
        }
    }

    /// A letter the donor does not know is the usage, wherever it stands.
    #[test]
    fn an_unknown_letter_is_the_usage() {
        for args in [&["-x", "x", "y"][..], &["-ax", "x", "y"][..], &["-nQ", "x", "y"][..]] {
            let mut sys = succeeding();
            let (status, said) = run(args, &mut sys);
            assert_eq!(status, Status::Usage, "{args:?}");
            assert_eq!(said, USAGE, "{args:?}");
        }
    }

    /// The usage line is the donor's, and its status is `usage`.
    #[test]
    fn the_usage_line_is_the_donors() {
        assert!(USAGE.starts_with("usage: mount "));
        assert!(USAGE.ends_with("[spec]\n"));
        assert_eq!(USAGE.chars().filter(|&c| c == '\n').count(), 1);

        let mut sys = succeeding();
        let (status, said) = run(&[], &mut sys);
        assert_eq!(status, Status::Usage);
        assert_eq!(status.message(), b"usage");
        assert_eq!(said.as_bytes(), USAGE.as_bytes());
    }

    /// Without `-n`, a server that needs no authentication (`fauth`
    /// fails) is mounted with no auth descriptor, and nothing is said.
    #[test]
    fn without_n_a_server_needing_no_auth_mounts_with_no_descriptor() {
        let mut sys = succeeding();
        let (status, said) = run(&["/srv/service", "/mnt", "spec"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(said, "");
        assert_eq!(sys.mounted, [(b"/mnt".to_vec(), Flags::default(), b"spec".to_vec())]);
        assert_eq!(sys.with_auth, [false]);
        assert!(sys.proxied.is_empty(), "no proxy without an auth descriptor");
        assert_eq!(sys.closed, [b"/srv/service".to_vec()]);
    }

    /// A server that asks for authentication gets `auth_proxy` with the
    /// key pattern and the mount carries the descriptor.
    #[test]
    fn a_server_needing_auth_is_proxied_and_mounted_with_the_descriptor() {
        let mut sys = Mock { needs_auth: true, ..Mock::default() };
        let (status, said) = run(&["-k", "dom=r9", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(said, "");
        assert_eq!(sys.proxied, [b"dom=r9".to_vec()]);
        assert_eq!(sys.with_auth, [true]);
    }

    /// An `auth_proxy` failure (no factotum) is said, and the mount still
    /// goes to the server, whose refusal is the mount's.
    #[test]
    fn an_auth_proxy_failure_is_said_and_the_server_judges_the_mount() {
        let mut sys = Mock {
            needs_auth: true,
            proxy_refusal: Some("'/mnt/factotum/rpc' does not exist"),
            mount_refusal: Some("authentication failed"),
            ..Mock::default()
        };
        let (status, said) = run(&["/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Mount);
        assert_eq!(
            said,
            "mount: auth_proxy: '/mnt/factotum/rpc' does not exist\n\
             mount: mount /mnt: authentication failed\n"
        );
        assert_eq!(sys.with_auth, [true]);
    }

    /// `-k`'s value never reaches any stream: no wording names it, and the
    /// silence it holds is the key's.
    #[test]
    fn the_key_value_never_appears_in_any_output() {
        const KEY: &str = "proto=p9any role=client SUPERSECRET";
        let commands: &[&[&str]] = &[
            &["-k", KEY, "/srv/service", "/mnt"],
            &["-q", "-k", KEY, "/srv/service", "/mnt"],
            &["-n", "-k", KEY, "/srv/service", "/mnt"],
            &["-k", KEY, "/no/srv", "/mnt"],
        ];
        for command in commands {
            let mut sys = succeeding();
            let (_, said) = run(command, &mut sys);
            assert!(!said.contains(KEY), "{command:?}: `{said}` carries the key");
        }
        let mut refused = Mock { open_refusal: Some("does not exist"), ..Mock::default() };
        let (_, said) = run(&["-k", KEY, "/no/srv", "/mnt"], &mut refused);
        assert!(!said.contains(KEY), "`{said}` carries the key");
    }

    /// `-q` swallows a mount refused without `-n`: nothing written, empty
    /// status.
    #[test]
    fn quiet_silences_a_refused_mount_without_n() {
        let mut sys = Mock { mount_refusal: Some("authentication required"), ..Mock::default() };
        let (status, said) = run(&["-q", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(status.message(), b"");
        assert_eq!(said, "");
        assert_eq!(sys.closed, [b"/srv/service".to_vec()]);
    }

    /// An open failure names the service and exits `open`.
    #[test]
    fn an_open_failure_names_the_service_and_exits_open() {
        let mut sys = Mock { open_refusal: Some("'/srv/x' does not exist"), ..Mock::default() };
        let (status, said) = run(&["/srv/x", "/mnt"], &mut sys);
        assert_eq!(status, Status::Open);
        assert_eq!(status.message(), b"open");
        assert_eq!(said, "mount: can't open /srv/x: '/srv/x' does not exist\n");
        assert!(sys.mounted.is_empty());
        assert!(sys.closed.is_empty(), "nothing was opened to close");
    }

    /// `-q` swallows an open failure: nothing written, empty status.
    #[test]
    fn quiet_silences_an_open_failure() {
        let mut sys = Mock { open_refusal: Some("does not exist"), ..Mock::default() };
        let (status, said) = run(&["-q", "/srv/x", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(status.message(), b"");
        assert_eq!(said, "");
    }

    /// A mount failure names the directory and exits `mount`.
    #[test]
    fn a_mount_failure_names_the_directory_and_exits_mount() {
        let mut sys = Mock { mount_refusal: Some("mount: bad directory"), ..Mock::default() };
        let (status, said) = run(&["-n", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Mount);
        assert_eq!(status.message(), b"mount");
        assert_eq!(said, "mount: mount /mnt: mount: bad directory\n");
        assert_eq!(sys.closed, [b"/srv/service".to_vec()]);
    }

    /// `-q` swallows a mount failure: nothing written, empty status.
    #[test]
    fn quiet_silences_a_mount_failure() {
        let mut sys = Mock { mount_refusal: Some("mount: bad directory"), ..Mock::default() };
        let (status, said) = run(&["-n", "-q", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(status.message(), b"");
        assert_eq!(said, "");
    }

    /// `-C` reaches the mount's flags and no other.
    #[test]
    fn the_cache_flag_reaches_the_mount() {
        let mut sys = succeeding();
        assert_eq!(run(&["-n", "-C", "/srv/service", "/mnt"], &mut sys).0, Status::Ok);
        assert_eq!(sys.mounted[0].1, Flags { cache: true, ..Flags::default() });
    }

    /// A successful mount says nothing, opens and closes one service.
    #[test]
    fn success_is_silent_and_empty() {
        let mut sys = succeeding();
        let (status, said) = run(&["-n", "/srv/service", "/mnt"], &mut sys);
        assert_eq!(status, Status::Ok);
        assert_eq!(status.message(), b"");
        assert_eq!(said, "");
        assert_eq!(sys.opened, [b"/srv/service".to_vec()]);
        assert_eq!(sys.closed, [b"/srv/service".to_vec()]);
        assert_eq!(sys.mounted.len(), 1);
    }

    /// The names and the spec are bytes: a command line that is not UTF-8
    /// reaches the kernel unchanged and is said back as it came.
    #[test]
    fn names_and_spec_are_bytes_not_utf8() {
        let service = OsString::from_vec(b"/srv/s\xffrvic\xfe".to_vec());
        let dir = OsString::from_vec(b"/m\xffnt".to_vec());
        let spec = OsString::from_vec(b"an\xffme".to_vec());
        let mut sys = succeeding();
        let mut err = Vec::new();
        let status = super::run(
            &[OsString::from("-n"), service.clone(), dir.clone(), spec.clone()],
            &mut sys,
            &mut err,
        );
        assert_eq!(status, Status::Ok);
        assert!(err.is_empty());
        assert_eq!(sys.opened, [service.as_encoded_bytes().to_vec()]);
        assert_eq!(
            sys.mounted,
            [(dir.as_encoded_bytes().to_vec(), Flags::default(), spec.as_encoded_bytes().to_vec())]
        );

        let mut sys = Mock { open_refusal: Some("does not exist"), ..Mock::default() };
        let mut err = Vec::new();
        let status = super::run(&[service.clone(), dir], &mut sys, &mut err);
        assert_eq!(status, Status::Open);
        assert_eq!(err, b"mount: can't open /srv/s\xffrvic\xfe: does not exist\n");
    }
}
