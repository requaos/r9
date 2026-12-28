//! `import [-abcC] [-E clear] [-e clear] [-k keypattern] [-s srvname]
//! system [remotefs] mountpoint`: Harvey cmd/import.c over the mesh.
//!
//! The dial and handshake are the cpu client's ([`crate::client::dial_mesh`])
//! with the aname [`EXPORT_ANAME`]; the server is cpusrv, which runs
//! `exportfs -r <tree>` as the verified user.  As cpu mounts `/mnt/term`,
//! the mount is of a local pipe whose far end a relay process seals onto
//! the call: the relay answers `OK` on the pipe once the session is up (or
//! the error), and the pipe is then mounted with the attach name
//! `/mnt/export<remotefs>`.  Harvey's plain-tcp exportfs (17007), its
//! p9any/p9sk1 auth, aan, ssl/tls and passive mode are refused.
//! `.planning/desktop-milestone/IMPORT-MESH-DESIGN.md` has the design.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::sync::Arc;

use crypto::lane::Direction;
use r9term_proto::mux::SealedAeadMux;

use crate::client::{Dialed, Duplex, MeshDial, dial_mesh};
use crate::pump::{Pump, Reader, Writer, checked_server_pump};
pub use crate::session::EXPORT_ANAME;

pub const USAGE: &str = "usage: import [-abcC] [-E clear] [-e clear] [-k keypattern] \
                         [-s srvname] system [remotefs] mountpoint";

/// The argument that runs this image as the relay.
pub const RELAY: &str = "--relay";

/// mount(2)'s flags, as import.c sets them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MountWant {
    pub after: bool,
    pub before: bool,
    pub create: bool,
    pub cache: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImportOpts {
    pub system: String,
    pub tree: String,
    pub mtpt: String,
    pub want: MountWant,
    pub keyspec: String,
    pub srvname: Option<String>,
}

fn refused(flag: char, value: &str) -> String {
    match flag {
        'A' => "import: -A: a mesh import always authenticates (noise_ik)".into(),
        'p' => "import: -p: aan is not served under mesh-only".into(),
        'B' => "import: -B: passive import is not served; exportfs never dials".into(),
        'o' | 'O' => "import: -o: there is no old 9P exportfs".into(),
        'm' => "import: -m: the tree travels in the attach name".into(),
        'E' => format!("import: -E {value}: the mesh seals the session; only clear is accepted"),
        'e' => format!("import: -e {value}: no ssl algorithms; the mesh seals the session"),
        _ => USAGE.into(),
    }
}

/// A dial string Harvey's exportfs answered: `net!host!exportfs` or 17007.
fn refuse_plain(system: &str) -> Result<(), String> {
    let port = system.rsplit_once('!').map(|(_, p)| p).or(system.rsplit_once(':').map(|(_, p)| p));
    if matches!(port, Some("exportfs" | "17007")) {
        return Err(format!(
            "import: {system}: exportfs over plain tcp (17007) is not served under mesh-only; \
             import dials cpusrv (17010)"
        ));
    }
    Ok(())
}

/// import.c's flags.
pub fn parse_args(args: &[String]) -> Result<ImportOpts, String> {
    let mut o = ImportOpts::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        let letters: Vec<char> = a[1..].chars().collect();
        let mut at = 0;
        while at < letters.len() {
            let c = letters[at];
            let rest: String = letters[at + 1..].iter().collect();
            let valued = matches!(c, 'E' | 'e' | 'k' | 's');
            let value = if !valued {
                String::new()
            } else if !rest.is_empty() {
                rest
            } else {
                i += 1;
                args.get(i).cloned().ok_or_else(|| USAGE.to_string())?
            };
            match c {
                'a' => (o.want.after, o.want.before) = (true, false),
                'b' => (o.want.after, o.want.before) = (false, true),
                'c' => o.want.create = true,
                'C' => o.want.cache = true,
                'd' | 'f' => {}
                'E' if value == "clear" => {}
                'e' if value.is_empty() || value == "clear" => {}
                'k' => {
                    if value.split_whitespace().any(|w| matches!(w, "proto=p9any" | "proto=p9sk1"))
                    {
                        return Err(format!(
                            "import: -k {value}: authentication is the domain's noise_ik"
                        ));
                    }
                    if !value.split_whitespace().any(|w| w.starts_with("profile=")) {
                        return Err(format!("import: -k {value}: a protected profile is required"));
                    }
                    if value
                        .split_whitespace()
                        .any(|w| !(w.starts_with("profile=") || w.starts_with("user=")))
                    {
                        return Err(format!(
                            "import: -k {value}: only profile=<name> is accepted"
                        ));
                    }
                    o.keyspec = format!("{} {value}", o.keyspec).trim().to_string();
                }
                's' => o.srvname = Some(value),
                _ => return Err(refused(c, &value)),
            }
            if valued {
                break;
            }
            at += 1;
        }
        i += 1;
    }
    let (system, tree, mtpt) = match &args[i.min(args.len())..] {
        [s, m] => (s, m, m),
        [s, t, m] => (s, t, m),
        _ => return Err(USAGE.into()),
    };
    refuse_plain(system)?;
    if !tree.starts_with('/') {
        return Err(format!("import: {tree}: the remote tree is a rooted path"));
    }
    o.system = system.clone();
    o.tree = tree.clone();
    o.mtpt = mtpt.clone();
    Ok(o)
}

/// The attach name for `tree`.
pub fn attach_name(tree: &str) -> String {
    let tree = tree.trim_end_matches('/');
    format!("{EXPORT_ANAME}{tree}")
}

/// The relay: dial and handshake, `OK` (or the error) on the pipe, then
/// the pump between the pipe's 9P and the sealed lanes.
pub fn relay<O: MeshDial + ?Sized>(
    o: &ImportOpts,
    os: &mut O,
    pipe_r: Reader,
    mut pipe_w: Writer,
) -> Result<Pump, String> {
    let dialed = dial_mesh(&o.system, None, &o.keyspec, EXPORT_ANAME, os, "import");
    let Dialed { conn: Duplex(r, w), secrets, .. } = match dialed {
        Ok(d) => d,
        Err(e) => {
            let _ = pipe_w.write_all(e.as_bytes()).and_then(|_| pipe_w.flush());
            return Err(e);
        }
    };
    let mux = SealedAeadMux::bootstrap(
        &secrets.session_secret,
        &secrets.h0,
        Direction::ClientToServer,
        Direction::ServerToClient,
        secrets.msize,
        false,
    );
    pipe_w.write_all(b"OK").and_then(|_| pipe_w.flush()).map_err(|e| format!("import: {e}"))?;
    Ok(checked_server_pump(
        mux,
        *secrets.token,
        r,
        w,
        pipe_r,
        pipe_w,
        Arc::new(|| true),
        Arc::new(|_: &str| {}),
    ))
}

/// What import does to its process.
pub trait ImportOs {
    type End: Read;
    /// Start the relay, detached, on a new pipe; the pipe's other end.
    fn start_relay(&mut self, o: &ImportOpts) -> Result<Self::End, String>;
    /// import.c's `post`: `/srv/<srvname>`, 0600, replacing one there.
    fn post(&mut self, end: &Self::End, srvname: &str) -> Result<(), String>;
    fn mount(
        &mut self,
        end: Self::End,
        mtpt: &str,
        want: MountWant,
        aname: &str,
    ) -> Result<(), String>;
}

/// import's main: the relay's `OK`, the post, the mount.
pub fn run<O: ImportOs>(o: &ImportOpts, os: &mut O) -> Result<(), String> {
    let mut end = os.start_relay(o)?;
    let mut buf = [0u8; 256];
    let n = end.read(&mut buf).map_err(|e| format!("import: relay: {e}"))?;
    if &buf[..n] != b"OK" {
        let why = String::from_utf8_lossy(&buf[..n]).into_owned();
        return Err(if why.is_empty() { "import: the relay exited".into() } else { why });
    }
    if let Some(name) = &o.srvname {
        os.post(&end, name)?;
    }
    os.mount(end, &o.mtpt, o.want, &attach_name(&o.tree))
        .map_err(|e| format!("import: can't mount {}: {e}", o.mtpt))
}

#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub mod live {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, mount};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use crate::client::live::{live_dial, live_factotum};

    /// The live import: its own image and arguments, for the relay.
    pub struct LiveImport {
        pub exe: PathBuf,
        pub args: Vec<String>,
    }

    impl MeshDial for LiveImport {
        fn dial(&mut self, host: &str, port: u16) -> Result<(Reader, Writer), String> {
            live_dial(host, port)
        }
        fn factotum(&mut self) -> Result<Box<dyn meshsession::RpcLine>, String> {
            live_factotum()
        }
        fn user(&mut self) -> String {
            meshsession::local_user()
        }
    }

    impl ImportOs for LiveImport {
        type End = File;

        // Command::spawn forks under RFNOTEG: the relay outlives import.
        fn start_relay(&mut self, _o: &ImportOpts) -> Result<File, String> {
            let (a, b) = std::io::pipe().map_err(|e| format!("import: pipe: {e}"))?;
            Command::new(&self.exe)
                .arg(RELAY)
                .args(&self.args)
                .stdin(Stdio::null())
                .stdout(Stdio::from(File::from(OwnedFd::from(b))))
                .spawn()
                .map_err(|e| format!("import: starting the relay: {e}"))?;
            Ok(File::from(OwnedFd::from(a)))
        }

        fn post(&mut self, end: &File, srvname: &str) -> Result<(), String> {
            let path = format!("/srv/{srvname}");
            let _ = std::fs::remove_file(&path);
            r9_9p::post::post_at(
                Path::new(&path),
                end.as_fd(),
                r9_9p::post::Posting::Lasting(0o600),
            )
            .map(drop)
            .map_err(|e| format!("import: post {path}: {e}"))?;
            // import.c's putenv(srvname, path).
            let _ = std::fs::write(format!("/env/{srvname}"), path);
            Ok(())
        }

        fn mount(
            &mut self,
            end: File,
            mtpt: &str,
            want: MountWant,
            aname: &str,
        ) -> Result<(), String> {
            let mut flags = match (want.after, want.before) {
                (true, _) => MountFlags::MAFTER,
                (_, true) => MountFlags::MBEFORE,
                _ => MountFlags::MREPL,
            };
            if want.create {
                flags = flags.union(MountFlags::MCREATE);
            }
            if want.cache {
                flags = flags.union(MountFlags::MCACHE);
            }
            mount(end.as_fd(), None, Path::new(mtpt), flags, aname).map_err(|e| e.to_string())
        }
    }

    /// The relay process: the pipe end is its fd 1.
    pub fn run_relay(o: &ImportOpts, os: &mut LiveImport) -> Result<i32, String> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open("#d/1")
            .map_err(|e| format!("import: relay pipe: {e}"))?;
        let w = pipe.try_clone().map_err(|e| e.to_string())?;
        let pump = relay(o, os, Box::new(pipe), Box::new(w))?;
        // Either direction ending (an unmount, the call gone) ends the relay.
        while !pump.outbound.is_finished() && !pump.inbound.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn harveys_flags_and_operands() {
        let o = parse_args(&a(&[
            "-bc",
            "-C",
            "-k",
            "profile=work",
            "-s",
            "x",
            "cpu1",
            "/usr/glenda",
            "/n/g",
        ]))
        .unwrap();
        assert_eq!(
            o,
            ImportOpts {
                system: "cpu1".into(),
                tree: "/usr/glenda".into(),
                mtpt: "/n/g".into(),
                want: MountWant { after: false, before: true, create: true, cache: true },
                keyspec: "profile=work".into(),
                srvname: Some("x".into()),
            }
        );
        let o = parse_args(&a(&["-a", "-E", "clear", "-e", "clear", "tcp!cpu1!17010", "/n/x"]))
            .unwrap();
        assert_eq!((o.tree.as_str(), o.mtpt.as_str()), ("/n/x", "/n/x"));
        assert_eq!(o.want, MountWant { after: true, ..MountWant::default() });
        assert!(parse_args(&a(&["cpu1"])).is_err());
        assert!(parse_args(&a(&["cpu1", "a", "b", "c"])).is_err());
        assert!(parse_args(&a(&["cpu1", "relative", "/n/x"])).unwrap_err().contains("rooted"));
        assert!(parse_args(&a(&["-z", "cpu1", "/n/x"])).is_err());
    }

    #[test]
    fn plain_tcp_and_harveys_auth_modes_are_refused() {
        for (args, word) in [
            (&["tcp!cpu1!exportfs", "/n/x"][..], "17007"),
            (&["tcp!cpu1!17007", "/n/x"], "17007"),
            (&["cpu1:17007", "/n/x"], "17007"),
            (&["-A", "cpu1", "/n/x"], "always authenticates"),
            (&["-k", "proto=p9any dom=x", "cpu1", "/n/x"], "noise_ik"),
            (&["-k", "profile=work dom=x", "cpu1", "/n/x"], "only profile"),
            (&["-p", "cpu1", "/n/x"], "aan"),
            (&["-E", "ssl", "cpu1", "/n/x"], "only clear"),
            (&["-E", "tls", "cpu1", "/n/x"], "only clear"),
            (&["-e", "rc4_256 sha1", "cpu1", "/n/x"], "no ssl"),
            (&["-B", "/n/x"], "passive"),
            (&["-o", "cpu1", "/n/x"], "old 9P"),
            (&["-m", "cpu1", "/n/x"], "attach name"),
            (&["-k", "dom=lab.r9", "cpu1", "/n/x"], "protected profile"),
        ] {
            let err = parse_args(&a(args)).unwrap_err();
            assert!(err.contains(word), "{args:?}: {err}");
        }
    }

    #[test]
    fn the_tree_is_the_attach_name_under_mnt_export() {
        assert_eq!(attach_name("/"), "/mnt/export");
        assert_eq!(attach_name("/usr/glenda"), "/mnt/export/usr/glenda");
        assert_eq!(attach_name("/usr/glenda/"), "/mnt/export/usr/glenda");
    }
}
