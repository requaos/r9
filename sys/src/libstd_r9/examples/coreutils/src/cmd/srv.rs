//! `srv` — post or mount a file server (`srv(1)`, Harvey's cmd/srv.c).
//!
//! `srv [-abcCemnq] [-s secs] [net!]host [srvname [mtpt]]` dials the host
//! (or, with `-e`, runs the command under `rc -c` with the conversation on
//! its standard input and output), posts the connection as
//! `/srv/<srvname>` and, when asked, mounts it.  Then it exits: the
//! posting is made without remove-on-close, so the service device's entry
//! holds the connection, and the entry outlives srv as the donor's does.

use std::io::Write;

/// The kernel's mount flags (sys/include/libc.h).
const MREPL: u32 = 0x0000;
const MBEFORE: u32 = 0x0001;
const MAFTER: u32 = 0x0002;
const MCREATE: u32 = 0x0004;
const MCACHE: u32 = 0x0010;

const USAGE: &str = "usage: srv [-abcCm] [net!]host [srvname [mtpt]]\n    or srv -e [-abcCm] command [srvname [mtpt]]";

/// What one run of srv does, worked out from its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub dest: String,
    pub srv: String,
    pub mtpt: String,
    pub exec: bool,
    pub domount: bool,
    pub reallymount: bool,
    pub flags: u32,
    pub noauth: bool,
    pub sleep_secs: u64,
}

/// The parsed arguments: Harvey's ARGBEGIN, then the operand cases.
pub fn plan(args: &[String]) -> Option<Plan> {
    let mut flags = MREPL;
    let (mut domount, mut reallymount, mut exec, mut noauth) = (false, false, false, false);
    let mut sleep_secs = 0;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            index += 1;
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            break;
        }
        let letters: Vec<char> = argument[1..].chars().collect();
        let mut at = 0;
        while at < letters.len() {
            match letters[at] {
                'a' | 'b' | 'c' | 'C' | 'm' => {
                    flags |= match letters[at] {
                        'a' => MAFTER,
                        'b' => MBEFORE,
                        'c' => MCREATE,
                        'C' => MCACHE,
                        _ => 0,
                    };
                    domount = true;
                    reallymount = true;
                }
                'e' => exec = true,
                'n' => noauth = true,
                'q' => {
                    domount = true;
                    reallymount = false;
                }
                'r' => {}
                's' => {
                    let attached: String = letters[at + 1..].iter().collect();
                    let value = if attached.is_empty() {
                        index += 1;
                        args.get(index).cloned()?
                    } else {
                        attached
                    };
                    sleep_secs = value.parse().unwrap_or(0);
                    at = letters.len();
                    continue;
                }
                _ => return None,
            }
            at += 1;
        }
        index += 1;
    }
    if flags & MAFTER != 0 && flags & MBEFORE != 0 {
        return None;
    }
    let operands = &args[index..];
    let tail = |address: &str| {
        let base = address.rsplit('/').next().unwrap_or(address).to_string();
        let host = base.split_once('!').map_or(base.as_str(), |(_, rest)| rest).to_string();
        (base, host)
    };
    let (srv, mtpt) = match operands {
        [address] => {
            let (base, host) = tail(address);
            (format!("/srv/{base}"), format!("/n/{host}"))
        }
        [address, name] => (format!("/srv/{name}"), format!("/n/{}", tail(address).1)),
        [_, name, mtpt] => {
            domount = true;
            reallymount = true;
            (format!("/srv/{name}"), mtpt.clone())
        }
        _ => return None,
    };
    Some(Plan {
        dest: operands[0].clone(),
        srv,
        mtpt,
        exec,
        domount,
        reallymount,
        flags,
        noauth,
        sleep_secs,
    })
}

/// libc's netmkaddr(dest, nil, "9fs"): a host alone, or `net!host`, gets
/// the default network and the 9fs service.
pub fn netmkaddr(dest: &str) -> String {
    match dest.matches('!').count() {
        0 => format!("net!{dest}!9fs"),
        1 => format!("{dest}!9fs"),
        _ => dest.to_string(),
    }
}

/// The socket address a dial string names, for a network std can dial.
pub fn dial_target(addr: &str) -> Result<(String, u16), String> {
    let mut parts = addr.splitn(3, '!');
    let (net, host, service) = match (parts.next(), parts.next(), parts.next()) {
        (Some(net), Some(host), Some(service)) => (net, host, service),
        _ => return Err(format!("bad dial string {addr}")),
    };
    if net != "net" && net != "tcp" {
        return Err(format!("network {net} is not dialable here"));
    }
    let port = match service {
        "9fs" => 564,
        number => number.parse().map_err(|_| format!("unknown service {service}"))?,
    };
    Ok((host.to_string(), port))
}

/// What srv does to the system, so that the donor's control flow is
/// tested on the host.
pub trait Ops {
    type Conn;
    fn exists(&mut self, srv: &str) -> bool;
    fn open(&mut self, srv: &str) -> Option<Self::Conn>;
    fn remove(&mut self, srv: &str);
    /// Starts `rc -c cmd` on one end of a pipe; the other end comes back,
    /// and nobody waits for the command.
    fn connect_cmd(&mut self, cmd: &str) -> Result<Self::Conn, String>;
    fn dial(&mut self, addr: &str) -> Result<Self::Conn, String>;
    fn sleep(&mut self, secs: u64);
    fn post(&mut self, srv: &str, conn: &Self::Conn) -> Result<(), String>;
    fn mount(&mut self, conn: &Self::Conn, plan: &Plan) -> Result<(), String>;
}

/// cmd/srv.c's main after ARGEND.
pub fn execute<O: Ops>(ops: &mut O, plan: &Plan, err: &mut dyn Write) -> i32 {
    let mut tries = 0;
    loop {
        tries += 1;
        let mut conn = None;
        if ops.exists(&plan.srv) {
            if !plan.domount {
                let _ = writeln!(err, "srv: {} already exists", plan.srv);
                return 0;
            }
            conn = ops.open(&plan.srv);
            if conn.is_none() {
                ops.remove(&plan.srv);
            }
        }
        let conn = match conn {
            Some(conn) => conn,
            None => {
                let (dest, made) = if plan.exec {
                    (plan.dest.clone(), ops.connect_cmd(&plan.dest))
                } else {
                    let dest = netmkaddr(&plan.dest);
                    let made = ops.dial(&dest);
                    (dest, made)
                };
                let conn = match made {
                    Ok(conn) => conn,
                    Err(error) => {
                        let _ = writeln!(err, "srv: dial {dest}: {error}");
                        return 1;
                    }
                };
                if plan.sleep_secs != 0 {
                    let _ = write!(err, "sleep...");
                    ops.sleep(plan.sleep_secs);
                }
                let _ = writeln!(err, "post...");
                if let Err(error) = ops.post(&plan.srv, &conn) {
                    let _ = writeln!(err, "srv {}: create({}): {error}", plan.dest, plan.srv);
                    return 1;
                }
                conn
            }
        };
        if !plan.domount || !plan.reallymount {
            return 0;
        }
        match ops.mount(&conn, plan) {
            Ok(()) => return 0,
            Err(error) => {
                let hungup = ["Hangup", "hungup", "timed out", "hangup", "closed pipe"]
                    .iter()
                    .any(|word| error.contains(word));
                if hungup {
                    ops.remove(&plan.srv);
                    if tries == 1 {
                        continue;
                    }
                }
                let _ = writeln!(err, "srv {}: mount failed: {error}", plan.dest);
                return 1;
            }
        }
    }
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let Some(plan) = plan(args) else {
        let _ = writeln!(err, "{USAGE}");
        return 2;
    };
    #[cfg(target_os = "r9")]
    {
        execute(&mut target::System, &plan, err)
    }
    #[cfg(not(target_os = "r9"))]
    {
        let _ = plan;
        let _ = writeln!(err, "srv: posting a service is an r9 target's");
        1
    }
}

#[cfg(target_os = "r9")]
mod target {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::os::r9::fs::OpenOptionsExt;
    use std::os::r9::{MountFlags, mount};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use super::{MAFTER, MBEFORE, MCACHE, MCREATE, Ops, Plan};

    pub struct System;

    impl Ops for System {
        type Conn = OwnedFd;

        fn exists(&mut self, srv: &str) -> bool {
            Path::new(srv).exists()
        }

        fn open(&mut self, srv: &str) -> Option<OwnedFd> {
            OpenOptions::new().read(true).write(true).open(srv).ok().map(OwnedFd::from)
        }

        fn remove(&mut self, srv: &str) {
            let _ = std::fs::remove_file(srv);
        }

        fn connect_cmd(&mut self, cmd: &str) -> Result<OwnedFd, String> {
            let (theirs, ours) = std::io::pipe().map_err(|e| e.to_string())?;
            let input = theirs.try_clone().map_err(|e| e.to_string())?;
            Command::new("/bin/rc")
                .args(["-c", cmd])
                .stdin(Stdio::from(input))
                .stdout(Stdio::from(theirs))
                .spawn()
                .map_err(|e| format!("exec failed: {e}"))?;
            Ok(OwnedFd::from(ours))
        }

        fn dial(&mut self, addr: &str) -> Result<OwnedFd, String> {
            let (host, port) = super::dial_target(addr)?;
            let stream =
                std::net::TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
            // The data file alone keeps the conversation; the stream's own
            // descriptor goes with it.
            stream.as_fd().try_clone_to_owned().map_err(|e| e.to_string())
        }

        fn sleep(&mut self, secs: u64) {
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }

        // Harvey's post(): create(srv, OWRITE, 0666), no ORCLOSE, so the
        // entry keeps the connection after srv exits.
        fn post(&mut self, srv: &str, conn: &OwnedFd) -> Result<(), String> {
            let mut posting: File = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o666)
                .open(srv)
                .map_err(|e| e.to_string())?;
            write!(posting, "{}", conn.as_raw_fd()).map_err(|e| format!("write: {e}"))
        }

        fn mount(&mut self, conn: &OwnedFd, plan: &Plan) -> Result<(), String> {
            let mut flags = MountFlags::MREPL;
            for (bit, flag) in [
                (MAFTER, MountFlags::MAFTER),
                (MBEFORE, MountFlags::MBEFORE),
                (MCREATE, MountFlags::MCREATE),
                (MCACHE, MountFlags::MCACHE),
            ] {
                if plan.flags & bit != 0 {
                    flags = flags.union(flag);
                }
            }
            mount(conn.as_fd(), None, Path::new(&plan.mtpt), flags, "").map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn names_come_from_the_address_as_the_donors() {
        let p = plan(&args(&["tcp!fs"])).unwrap();
        assert_eq!((p.srv.as_str(), p.mtpt.as_str()), ("/srv/tcp!fs", "/n/fs"));
        assert!(!p.domount);
        let p = plan(&args(&["/net/tcp!fs", "boot"])).unwrap();
        assert_eq!((p.srv.as_str(), p.mtpt.as_str()), ("/srv/boot", "/n/fs"));
        let p = plan(&args(&["-e", "ramfs -i", "rt", "/n/rt"])).unwrap();
        assert_eq!((p.srv.as_str(), p.mtpt.as_str()), ("/srv/rt", "/n/rt"));
        assert!(p.exec && p.domount && p.reallymount);
    }

    #[test]
    fn flags_are_the_donors() {
        let p = plan(&args(&["-ac", "h"])).unwrap();
        assert_eq!(p.flags, MAFTER | MCREATE);
        assert!(p.domount && p.reallymount);
        let p = plan(&args(&["-q", "h"])).unwrap();
        assert!(p.domount && !p.reallymount);
        let p = plan(&args(&["-s", "3", "-n", "h"])).unwrap();
        assert_eq!(p.sleep_secs, 3);
        assert!(p.noauth);
        assert!(plan(&args(&["-ab", "h"])).is_none());
        assert!(plan(&args(&["-z", "h"])).is_none());
        assert!(plan(&args(&[])).is_none());
        assert!(plan(&args(&["a", "b", "c", "d"])).is_none());
        assert!(plan(&args(&["-s"])).is_none());
    }

    #[test]
    fn dial_strings_take_the_9fs_default() {
        assert_eq!(netmkaddr("fs"), "net!fs!9fs");
        assert_eq!(netmkaddr("tcp!fs"), "tcp!fs!9fs");
        assert_eq!(netmkaddr("tcp!fs!5640"), "tcp!fs!5640");
        assert_eq!(dial_target("net!10.0.2.2!9fs").unwrap(), ("10.0.2.2".into(), 564));
        assert_eq!(dial_target("tcp!1.2.3.4!17").unwrap(), ("1.2.3.4".into(), 17));
        assert!(dial_target("il!fs!9fs").is_err());
        assert!(dial_target("tcp!fs!exportfs").is_err());
    }

    #[derive(Default)]
    struct Fake {
        posted: Vec<String>,
        existing: Option<String>,
        open_fails: bool,
        removed: Vec<String>,
        mounts: Vec<String>,
        mount_errors: Vec<String>,
        started: Vec<String>,
    }

    impl Ops for Fake {
        type Conn = String;
        fn exists(&mut self, srv: &str) -> bool {
            self.existing.as_deref() == Some(srv) || self.posted.iter().any(|p| p == srv)
        }
        fn open(&mut self, srv: &str) -> Option<String> {
            (!self.open_fails).then(|| format!("open {srv}"))
        }
        fn remove(&mut self, srv: &str) {
            self.removed.push(srv.into());
            self.existing = None;
            self.posted.retain(|p| p != srv);
        }
        fn connect_cmd(&mut self, cmd: &str) -> Result<String, String> {
            self.started.push(cmd.into());
            Ok(format!("pipe {cmd}"))
        }
        fn dial(&mut self, addr: &str) -> Result<String, String> {
            if addr.contains("down") { Err("connection refused".into()) } else { Ok(addr.into()) }
        }
        fn sleep(&mut self, _secs: u64) {}
        fn post(&mut self, srv: &str, _conn: &String) -> Result<(), String> {
            self.posted.push(srv.into());
            Ok(())
        }
        fn mount(&mut self, conn: &String, plan: &Plan) -> Result<(), String> {
            if let Some(error) = self.mount_errors.pop() {
                return Err(error);
            }
            self.mounts.push(format!("{conn} {}", plan.mtpt));
            Ok(())
        }
    }

    fn go(fake: &mut Fake, parts: &[&str]) -> (i32, String) {
        let mut err = Vec::new();
        let code = execute(fake, &plan(&args(parts)).unwrap(), &mut err);
        (code, String::from_utf8(err).unwrap())
    }

    #[test]
    fn exec_posts_mounts_and_returns_without_waiting() {
        let mut fake = Fake::default();
        let (code, _) = go(&mut fake, &["-e", "ramfs -i", "rt", "/n/rt"]);
        assert_eq!(code, 0);
        assert_eq!(fake.started, ["ramfs -i"]);
        assert_eq!(fake.posted, ["/srv/rt"]);
        assert_eq!(fake.mounts, ["pipe ramfs -i /n/rt"]);
    }

    #[test]
    fn a_post_alone_does_not_mount() {
        let mut fake = Fake::default();
        assert_eq!(go(&mut fake, &["tcp!10.0.0.1", "fs"]).0, 0);
        assert_eq!(fake.posted, ["/srv/fs"]);
        assert!(fake.mounts.is_empty());
    }

    #[test]
    fn an_existing_entry_is_reused_or_reported() {
        let mut fake = Fake { existing: Some("/srv/fs".into()), ..Fake::default() };
        let (code, err) = go(&mut fake, &["tcp!h", "fs"]);
        assert_eq!(code, 0);
        assert!(err.contains("/srv/fs already exists"), "{err}");
        let (code, _) = go(&mut fake, &["-m", "tcp!h", "fs"]);
        assert_eq!(code, 0);
        assert_eq!(fake.mounts, ["open /srv/fs /n/h"]);
        assert!(fake.posted.is_empty());

        let mut fake =
            Fake { existing: Some("/srv/fs".into()), open_fails: true, ..Fake::default() };
        assert_eq!(go(&mut fake, &["-q", "tcp!h", "fs"]).0, 0);
        assert_eq!(fake.removed, ["/srv/fs"]);
        assert_eq!(fake.posted, ["/srv/fs"]);
        assert!(fake.mounts.is_empty());
    }

    #[test]
    fn a_hung_up_mount_redials_once() {
        let mut fake =
            Fake { mount_errors: vec!["i/o on hungup channel".into()], ..Fake::default() };
        assert_eq!(go(&mut fake, &["-m", "tcp!h", "fs"]).0, 0);
        assert_eq!(fake.removed, ["/srv/fs"]);
        assert_eq!(fake.posted, ["/srv/fs"]);
        assert_eq!(fake.mounts.len(), 1);

        let mut fake = Fake { mount_errors: vec!["permission denied".into()], ..Fake::default() };
        let (code, err) = go(&mut fake, &["-m", "tcp!h", "fs"]);
        assert_eq!(code, 1);
        assert!(err.contains("mount failed: permission denied"), "{err}");
    }

    #[test]
    fn a_failed_dial_is_reported() {
        let mut fake = Fake::default();
        let (code, err) = go(&mut fake, &["tcp!down"]);
        assert_eq!(code, 1);
        assert!(err.contains("srv: dial tcp!down!9fs: connection refused"), "{err}");
    }

    #[test]
    fn usage_is_exit_two_and_the_host_cannot_post() {
        assert_eq!(run(&args(&[]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-e", "cat"]), &mut Vec::new()), 1);
        assert_eq!(run(&args(&["-s"]), &mut Vec::new()), 2);
    }
}
