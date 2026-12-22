//! The graphical login console's decisions (login step 5).
//!
//! fbcons never sees a key.  It hands the typed name and passphrase to the
//! boot factotum (`factotum::login::terminal_login`), which unlocks
//! `/usr/<name>/lib/mesh.vault` and checks the certificate, the user flag
//! and the directory entry.  On success `#c/hostowner` becomes the user
//! before termrc goes on to start rio (owner Q3).

#![forbid(unsafe_code)]

pub mod font;
pub mod screen;
pub mod timing;

use std::fs::OpenOptions;
use std::io::Write;

use factotum::login::{
    FactotumIo, LOGIN_KEYS, STALE_CRL_WARNING, TerminalHost, load_public_keys, terminal_login,
};

/// The prompts the screen shows (the evidence harness keys on their widths).
pub const USER_PROMPT: &str = "user: ";
/// See [`USER_PROMPT`].
pub const PASSPHRASE_PROMPT: &str = "passphrase: ";

/// What one attempt left on the screen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attempt {
    /// The session may start.
    pub accepted: bool,
    /// The status line.
    pub status: String,
}

/// One login attempt.
pub fn attempt(
    io: &mut impl FactotumIo,
    host: &mut impl TerminalHost,
    user: &str,
    passphrase: &str,
) -> Attempt {
    match terminal_login(io, host, user, passphrase) {
        Ok(ok) if ok.crl_stale => {
            Attempt { accepted: true, status: format!("login accepted; {STALE_CRL_WARNING}") }
        }
        Ok(_) => Attempt { accepted: true, status: "login accepted".to_string() },
        Err(e) => Attempt { accepted: false, status: format!("{e}; try again") },
    }
}

/// How fbcons was invoked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    /// `fbcons [-p pid]`: prompt for a login; with `-p`, supervise the
    /// session whose note group `pid` leads (termrc passes its `$pid`).
    Login { session: Option<u32> },
    /// `fbcons -w pid user`: the login-session supervisor (login step 9).
    Watch { pid: u32, user: String },
    /// `fbcons --version`.
    Version,
}

/// The usage line.
pub const USAGE: &str = "usage: fbcons [-p pid] | fbcons -w pid user";

/// Parse fbcons's arguments.
pub fn parse_args(args: &[String]) -> Result<Mode, String> {
    let pid = |s: &str| s.parse::<u32>().map_err(|_| format!("bad pid {s}; {USAGE}"));
    match args {
        [] => Ok(Mode::Login { session: None }),
        [v] if v == "--version" => Ok(Mode::Version),
        [p, n] if p == "-p" => Ok(Mode::Login { session: Some(pid(n)?) }),
        [w, n, user] if w == "-w" => Ok(Mode::Watch { pid: pid(n)?, user: user.clone() }),
        _ => Err(USAGE.to_string()),
    }
}

/// Load the machine's public login keys into the boot factotum.
pub fn load_login_keys(io: &mut impl FactotumIo) -> Result<usize, String> {
    let text = std::fs::read_to_string(LOGIN_KEYS).map_err(|e| format!("{LOGIN_KEYS}: {e}"))?;
    load_public_keys(io, &text)
}

/// `#c/hostowner`, written once the login checks pass.
pub struct ConsHost;

impl TerminalHost for ConsHost {
    fn write_hostowner(&mut self, user: &str) -> Result<(), String> {
        OpenOptions::new()
            .write(true)
            .open("#c/hostowner")
            .and_then(|mut f| f.write_all(user.as_bytes()))
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A factotum that answers ctl with a scripted unlock result.
    struct Scripted {
        unlock: Result<(), String>,
        listing: String,
        lines: Vec<String>,
    }

    impl FactotumIo for Scripted {
        fn ctl_write(&mut self, line: &str) -> Result<(), String> {
            self.lines.push(line.to_string());
            if line.starts_with("unlock ") { self.unlock.clone() } else { Ok(()) }
        }
        fn ctl_read(&mut self) -> Result<String, String> {
            Ok(self.listing.clone())
        }
        fn rpc_open(&mut self) -> Result<usize, String> {
            Err("unused".into())
        }
        fn rpc(&mut self, _: usize, _: &[u8]) -> Result<Vec<u8>, String> {
            Err("unused".into())
        }
    }

    #[derive(Default)]
    struct Host(Option<String>);

    impl TerminalHost for Host {
        fn write_hostowner(&mut self, user: &str) -> Result<(), String> {
            self.0 = Some(user.to_string());
            Ok(())
        }
    }

    fn io(unlock: Result<(), &str>, listing: &str) -> Scripted {
        Scripted {
            unlock: unlock.map_err(str::to_string),
            listing: listing.to_string(),
            lines: Vec::new(),
        }
    }

    #[test]
    fn accepted_login_sets_the_hostowner_and_never_echoes_the_passphrase() {
        let mut f = io(Ok(()), "key proto=mesh_id dom=r9 user=alice cert=00 !priv?\n");
        let mut host = Host::default();
        let a = attempt(&mut f, &mut host, "alice", "pass phrase");
        assert_eq!(a, Attempt { accepted: true, status: "login accepted".into() });
        assert_eq!(host.0.as_deref(), Some("alice"));
        assert_eq!(
            f.lines,
            ["unlock vault=/usr/alice/lib/mesh.vault user=alice !passphrase='pass phrase'"]
        );
    }

    #[test]
    fn refusals_read_like_harvey_and_leave_the_hostowner_alone() {
        for (err, want) in [
            ("vault: wrong passphrase or altered vault", "login incorrect; try again"),
            ("/usr/alice/lib/mesh.vault: file does not exist", "login incorrect; try again"),
            (
                "unlock: alice: uid 1001 has no directory entry",
                "alice: not in the domain user directory; try again",
            ),
            ("unlock: alice: not a user certificate", "alice: not a user certificate; try again"),
            (
                "vault: mesh_id cert refused: RevokedSerial(9)",
                "alice: certificate revoked; try again",
            ),
        ] {
            let mut host = Host::default();
            let a = attempt(&mut io(Err(err), ""), &mut host, "alice", "x");
            assert_eq!(a, Attempt { accepted: false, status: want.into() }, "{err}");
            assert_eq!(host.0, None);
        }
    }

    #[test]
    fn a_stale_crl_is_a_warning_on_an_accepted_login() {
        let mut f = io(Ok(()), "key proto=mesh_id dom=r9 user=alice crl=stale cert=00\n");
        let a = attempt(&mut f, &mut Host::default(), "alice", "x");
        assert!(a.accepted);
        assert!(a.status.contains("mesh dials refused until it is refreshed"), "{}", a.status);
    }

    /// `#c/hostowner` with the kernel's hostowner rename (LOGIN-STEP5-kernel.diff,
    /// Harvey `hostownerwrite`): only the hostowner may write, and every
    /// proc it owned (the writer, termrc, factotum) takes the new name.
    struct RenamingCons {
        hostowner: String,
        procs: Vec<(&'static str, String)>,
        writer: &'static str,
    }

    impl TerminalHost for RenamingCons {
        fn write_hostowner(&mut self, user: &str) -> Result<(), String> {
            let me = self.procs.iter().find(|(n, _)| *n == self.writer).unwrap().1.clone();
            if me != self.hostowner {
                return Err("devcons: hostowner write requires the hostowner".into());
            }
            let old = std::mem::replace(&mut self.hostowner, user.to_string());
            for (_, u) in self.procs.iter_mut().filter(|(_, u)| *u == old) {
                *u = user.to_string();
            }
            Ok(())
        }
    }

    fn boot_procs() -> Vec<(&'static str, String)> {
        ["termrc", "factotum", "fbcons", "cpusrv"]
            .into_iter()
            .map(|n| (n, "glenda".to_string()))
            .chain([("other", "norbert".to_string())])
            .collect()
    }

    #[test]
    fn the_session_runs_as_the_renamed_hostowner() {
        let mut cons =
            RenamingCons { hostowner: "glenda".into(), procs: boot_procs(), writer: "fbcons" };
        let mut f = io(Ok(()), "key proto=mesh_id dom=r9 user=alice cert=00\n");
        assert!(attempt(&mut f, &mut cons, "alice", "x").accepted);
        assert_eq!(cons.hostowner, "alice");
        for (name, user) in &cons.procs {
            let want = if *name == "other" { "norbert" } else { "alice" };
            assert_eq!(user, want, "{name}");
        }
        // The desktop generation's activation starts the boot factotum
        // before termrc runs fbcons; the session takes its user from the
        // renamed hostowner once fbcons succeeds and ends in rio.
        let termrc = include_str!("../../../../../../xtask/fixtures/desktop/termrc");
        let desktop = include_str!("../../../../../../gates/nix/desktop.nix");
        let factotum =
            desktop.find("factotum -s factotum -m /mnt").expect("desktop activation starts factotum");
        let activation = desktop.find("system.activationScripts").expect("desktop activation hook");
        let login = termrc.find("while (! fbcons").expect("termrc runs fbcons");
        let user = termrc.find("user=`{cat '#c/hostowner'}").expect("user from #c/hostowner");
        let rio = termrc.find("exec rio").expect("termrc ends in rio");
        assert!(activation < factotum, "the desktop activation hook starts factotum");
        assert!(login < user && user < rio, "the termrc login order");
        assert_eq!(desktop.matches("factotum -s factotum").count(), 1, "one boot factotum");
        assert_eq!(termrc.matches("factotum -s factotum").count(), 0, "termrc starts no factotum");
    }

    #[test]
    fn only_the_hostowner_may_rename_the_session() {
        let mut procs = boot_procs();
        procs[2].1 = "norbert".into();
        let mut cons = RenamingCons { hostowner: "glenda".into(), procs, writer: "fbcons" };
        let mut f = io(Ok(()), "");
        let a = attempt(&mut f, &mut cons, "alice", "x");
        assert!(!a.accepted, "{a:?}");
        assert!(a.status.contains("requires the hostowner"), "{}", a.status);
        assert_eq!(cons.hostowner, "glenda");
        assert!(cons.procs.iter().all(|(_, u)| u != "alice"));
    }

    #[test]
    fn the_session_pid_and_the_watch_mode_parse() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&[]), Ok(Mode::Login { session: None }));
        assert_eq!(a(&["-p", "17"]), Ok(Mode::Login { session: Some(17) }));
        assert_eq!(a(&["-w", "17", "glenda"]), Ok(Mode::Watch { pid: 17, user: "glenda".into() }));
        assert_eq!(a(&["--version"]), Ok(Mode::Version));
        assert!(a(&["-p", "x"]).is_err() && a(&["-w", "1"]).is_err());
    }
}
