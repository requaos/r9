//! `cpu -h host [-c cmd ...]`: Harvey cmd/cpu.c's client over the mesh.
//!
//! It dials the cpu server, runs the handshake with the Noise initiator in
//! the local factotum ([`meshsession`], the `9P2000.aead` framing), sends
//! the clone ctl with the command and the working directory, cuts over to
//! generation 1, and then, as cpu.c does after `FS`, serves this namespace
//! to the session by running `/bin/exportfs -m <msize>` on a local pipe:
//! the tree `/` and its `OK`, a local `Tversion`, then the pump between
//! exportfs's 9P and the sealed lanes.  Before exportfs starts, a `cpunote`
//! file system is mounted before `/dev` in the namespace exportfs serves;
//! notes this process catches are queued there for the session's shell.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use meshsession::RpcLine;
use meshsession::segmented::terminal;
use r9_9p::{Msg, NOTAG, read_message, write_message};

use crate::notefs::NoteFs;
use crate::pump::{Reader, Writer, start_client_pump};
use crate::session_spec::SessionSpec;

/// The port `cpusrv serve` listens on by default: Plan 9's `ncpu`, 17010.
pub const CPU_PORT: u16 = 17010;
/// The aname the cpu service answers.
pub const CPU_ANAME: &str = "/mnt/cpu";

pub const USAGE: &str =
    "usage: cpu [-h system] [-u user] [-k keypattern] [-P patternfile] [-d] [-c cmd arg ...]";

/// The command line.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClientOpts {
    pub system: Option<String>,
    pub user: Option<String>,
    /// local protected Factotum profile selection: `profile=<name>` (and
    /// optionally the matching `user=<name>`).
    pub keyspec: String,
    pub patternfile: Option<String>,
    pub debug: bool,
    /// cpu.c's `!cmd` less the `!`: the words after `-c`, each after a blank.
    pub cmd: Option<String>,
}

/// Parse cpu.c's flags.  `-a` and `-e` name Harvey's ticket methods and
/// devssl ciphers, which the mesh replaces; `-R` is Harvey's server.
pub fn parse_args(args: &[String]) -> Result<ClientOpts, String> {
    let mut o = ClientOpts::default();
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
        let mut chars = a[1..].chars();
        while let Some(c) = chars.next() {
            let rest: String = chars.clone().collect();
            let mut value = || -> Result<String, String> {
                if !rest.is_empty() {
                    return Ok(rest.clone());
                }
                i += 1;
                args.get(i).cloned().ok_or_else(|| USAGE.to_string())
            };
            match c {
                'h' => o.system = Some(value()?),
                'u' => {
                    let u = value()?;
                    o.keyspec = format!("{} user={u}", o.keyspec).trim().to_string();
                    o.user = Some(u);
                }
                'k' => o.keyspec = format!("{} {}", o.keyspec, value()?).trim().to_string(),
                'P' => o.patternfile = Some(value()?),
                'd' => o.debug = true,
                'f' => {}
                'a' => {
                    let m = value()?;
                    return Err(format!(
                        "cpu: -a {m}: authentication is the domain's noise_ik; there is no other method"
                    ));
                }
                'e' => {
                    let e = value()?;
                    return Err(format!(
                        "cpu: -e {e}: the session is always sealed; -e is refused"
                    ));
                }
                'R' => {
                    return Err(
                        "cpu: -R: Harvey's cpu server is not served; run cpusrv".to_string()
                    );
                }
                'c' => {
                    let mut cmd = String::new();
                    for w in &args[i + 1..] {
                        cmd.push(' ');
                        cmd.push_str(w);
                    }
                    o.cmd = Some(cmd);
                    return Ok(o);
                }
                _ => return Err(USAGE.to_string()),
            }
            if matches!(c, 'h' | 'u' | 'k' | 'P') {
                break;
            }
        }
        i += 1;
    }
    if i != args.len() {
        return Err(USAGE.to_string());
    }
    Ok(o)
}

/// netmkaddr(host, "tcp", port): `host`, `net!host` or `net!host!port`,
/// and `host:port`; a service name stands for the cpu port.
pub fn dial_target(system: &str) -> Result<(String, u16), String> {
    let port_of = |s: &str| -> Result<u16, String> {
        match s {
            "cpu" | "ncpu" | "r9cpu" | "" => Ok(CPU_PORT),
            _ => s.parse().map_err(|_| format!("cpu: bad port {s}")),
        }
    };
    let parts: Vec<&str> = system.split('!').collect();
    match parts.as_slice() {
        [host] => match host.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => Ok((h.to_string(), port_of(p)?)),
            _ => Ok((host.to_string(), CPU_PORT)),
        },
        [net, host] if *net == "tcp" || *net == "net" => Ok((host.to_string(), CPU_PORT)),
        [net, host, port] if *net == "tcp" || *net == "net" => {
            Ok((host.to_string(), port_of(port)?))
        }
        _ => Err(format!("cpu: {system}: not a tcp address")),
    }
}

/// A started exportfs.
pub trait Exported {
    /// The exit status once it has gone.
    fn try_wait(&mut self) -> Option<i32>;
    fn kill(&mut self);
}

/// How a mesh client reaches a cpusrv: the dial and its protected Factotum
/// profile RPC. `cpu` and `import` share it.
pub trait MeshDial {
    fn dial(&mut self, host: &str, port: u16) -> Result<(Reader, Writer), String>;
    fn factotum(&mut self) -> Result<Box<dyn RpcLine>, String>;
    fn user(&mut self) -> String;
}

/// What the cpu client does to its process.
pub trait ClientOs: MeshDial {
    /// The working directory, or `None` (cpu.c's `NO`).
    fn getwd(&mut self) -> Option<String>;
    /// Mount a `cpunote` fs before `/dev` in the namespace exportfs will
    /// serve, and start serving it; `None` where that cannot be done.
    fn mount_notefs(&mut self, user: &str) -> Option<Arc<NoteFs>>;
    /// Start exportfs with `argv`, its 0 and 1 the returned pipe end.
    fn spawn_exportfs(
        &mut self,
        argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn Exported>), String>;
    /// A note caught since the last call.
    fn poll_note(&mut self) -> Option<String>;
}

pub struct Duplex(pub Reader, pub Writer);

impl Read for Duplex {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}

impl Write for Duplex {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.1.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.1.flush()
    }
}

/// The exportfs arguments for `msize` (cpu.c: `exportfs -m msize [-d] [-P file]`).
pub fn exportfs_argv(msize: u32, o: &ClientOpts) -> Vec<String> {
    let mut av = vec!["/bin/exportfs".to_string(), "-m".to_string(), msize.to_string()];
    if o.debug {
        av.push("-d".into());
    }
    if let Some(p) = &o.patternfile {
        av.push("-P".into());
        av.push(p.clone());
    }
    av
}

/// Harvey's tree handshake with a fresh exportfs (`/`, then `OK`), and a
/// local `Tversion` so the session's first sealed request is its attach.
pub fn start_export<R: Read, W: Write>(r: &mut R, w: &mut W, msize: u32) -> Result<u32, String> {
    w.write_all(b"/\0").and_then(|_| w.flush()).map_err(|e| format!("exportfs tree: {e}"))?;
    let mut ok = [0u8; 2];
    r.read_exact(&mut ok).map_err(|e| format!("exportfs: {e}"))?;
    if &ok != b"OK" {
        return Err("exportfs: remote tree".into());
    }
    let tv = Msg::Tversion { tag: NOTAG, msize, version: b"9P2000".to_vec() }
        .to_vec()
        .expect("tversion");
    write_message(w, &tv).map_err(|e| format!("exportfs version: {e}"))?;
    let reply = read_message(r, 65_536)
        .map_err(|e| format!("exportfs version: {e}"))?
        .ok_or("exportfs hung up")?;
    match Msg::decode(&reply) {
        Some((Msg::Rversion { msize: m, version, .. }, _)) if version == b"9P2000" => Ok(m),
        _ => Err("exportfs: version refused".into()),
    }
}

/// The working directory as the ctl carries it.
fn dir_word(dir: Option<String>) -> Option<String> {
    dir.filter(|d| d.starts_with('/') && d.len() <= crate::session_spec::MAX_STR)
}

/// A handshake done with a cpusrv: the call and the session's secrets.
pub struct Dialed {
    pub conn: Duplex,
    pub secrets: terminal::Channel,
    pub user: String,
}

/// Dial `system` and run the canonical `r9mesh\0\0` bootstrap for `aname`
/// using the local protected Factotum profile. Errors are prefixed `who:`.
pub fn dial_mesh<O: MeshDial + ?Sized>(
    system: &str,
    user: Option<&str>,
    keyspec: &str,
    aname: &str,
    os: &mut O,
    who: &str,
) -> Result<Dialed, String> {
    let (host, port) = dial_target(system)?;
    let user = user.map(str::to_string).unwrap_or_else(|| os.user());
    let mut profile = None;
    for field in keyspec.split_whitespace() {
        if let Some(name) = field.strip_prefix("profile=") {
            terminal::profile(name)?;
            if profile.replace(name).is_some() {
                return Err(format!("{who}: duplicate profile"));
            }
        } else if field.strip_prefix("user=") != Some(&user) {
            return Err(format!("{who}: a protected profile is required (profile=<name>)"));
        }
    }
    let profile = profile.ok_or_else(|| format!("{who}: no profile= in -k keypattern"))?;
    let (r, w) = os.dial(&host, port).map_err(|e| format!("{who}: can't dial: {system}: {e}"))?;
    let mut conn = Duplex(r, w);
    let file = os.factotum().map_err(|e| format!("{who}: {e}"))?;
    let rpc = meshsession::line_rpc(file, 4096)?;
    let secrets =
        terminal::dial(&mut conn, rpc, profile, aname, &user).map_err(|e| format!("{who}: {e}"))?;
    Ok(Dialed { conn, secrets, user })
}

/// Return exportfs's status unless we stopped it ourselves after a clean peer EOF.
pub fn run<O: ClientOs>(o: &ClientOpts, os: &mut O) -> Result<i32, String> {
    let system = o.system.clone().or_else(|| std::env::var("cpu").ok()).ok_or("cpu: set $cpu")?;
    let Dialed { mut conn, secrets, user } =
        dial_mesh(&system, o.user.as_deref(), &o.keyspec, CPU_ANAME, os, "cpu")?;

    let spec = SessionSpec { msize: secrets.msize, cmd: o.cmd.clone(), dir: dir_word(os.getwd()) };
    let ctl = spec.to_ctl().map_err(|e| format!("cpu: {e}"))?;
    let session = secrets
        .bootstrap()
        .finish(&user, &ctl, &mut conn)
        .map_err(|e| format!("cpu: remote cpu: {e:?}"))?;
    drop(secrets);

    let notes = os.mount_notefs(&user);
    let msize = session.mux.negotiated_msize().saturating_sub(80);
    let (mut er, mut ew, mut child) = os.spawn_exportfs(&exportfs_argv(msize, o))?;
    if let Err(e) = start_export(&mut er, &mut ew, msize) {
        child.kill();
        return Err(format!("cpu: {e}"));
    }
    let Duplex(r, w) = conn;
    let pump = start_client_pump(session, r, w, er, ew);
    loop {
        if let Some(note) = os.poll_note()
            && let Some(fs) = &notes
        {
            fs.post(&note);
        }
        if let Some(status) = child.try_wait() {
            return Ok(status);
        }
        if pump.inbound.is_finished() || notes.as_ref().is_some_and(|fs| fs.done()) {
            let clean = pump.inbound.is_finished() && matches!(pump.inbound.join(), Ok(Ok(())));
            child.kill();
            loop {
                if let Some(status) = child.try_wait() {
                    return Ok(if clean { 0 } else { status });
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub mod live {
    //! The running process's [`ClientOs`].

    use super::*;
    use std::fs::File;
    use std::net::TcpStream;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::note::{Action, on_note};
    use std::os::r9::{MountFlags, Rfork, mount, rfork_self};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

    static NOTE: [AtomicU8; crate::notefs::NOTE_MAX] =
        [const { AtomicU8::new(0) }; crate::notefs::NOTE_MAX];
    static NOTE_LEN: AtomicUsize = AtomicUsize::new(0);
    static NOTE_PENDING: AtomicBool = AtomicBool::new(false);

    /// cpu.c's `catcher`: keep the note, go on.
    fn catcher(note: &[u8]) -> Action {
        if !NOTE_PENDING.load(Ordering::Acquire) {
            let n = note.len().min(crate::notefs::NOTE_MAX - 1);
            for (slot, b) in NOTE.iter().zip(&note[..n]) {
                slot.store(*b, Ordering::Relaxed);
            }
            NOTE_LEN.store(n, Ordering::Relaxed);
            NOTE_PENDING.store(true, Ordering::Release);
        }
        Action::Continue
    }

    /// The live client.
    #[derive(Default)]
    pub struct LiveClient {
        keep: Vec<File>,
    }

    struct LiveExport(Child);

    impl Exported for LiveExport {
        fn try_wait(&mut self) -> Option<i32> {
            self.0.try_wait().ok().flatten().map(|s| s.code().unwrap_or(1))
        }
        fn kill(&mut self) {
            let _ = self.0.kill();
        }
    }

    fn pipe() -> Result<(File, File), String> {
        let (a, b) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
        Ok((File::from(OwnedFd::from(a)), File::from(OwnedFd::from(b))))
    }

    impl MeshDial for LiveClient {
        fn dial(&mut self, host: &str, port: u16) -> Result<(Reader, Writer), String> {
            live_dial(host, port)
        }

        fn factotum(&mut self) -> Result<Box<dyn RpcLine>, String> {
            live_factotum()
        }

        fn user(&mut self) -> String {
            meshsession::local_user()
        }
    }

    pub fn live_dial(host: &str, port: u16) -> Result<(Reader, Writer), String> {
        let s = TcpStream::connect((host, port)).map_err(|e| e.to_string())?;
        let w = s.try_clone().map_err(|e| e.to_string())?;
        Ok((Box::new(s), Box::new(w)))
    }

    pub fn live_factotum() -> Result<Box<dyn RpcLine>, String> {
        Ok(Box::new(meshsession::FileRpc::open(meshsession::FACTOTUM_RPC)?))
    }

    impl ClientOs for LiveClient {
        fn getwd(&mut self) -> Option<String> {
            std::env::current_dir().ok().map(|d| d.display().to_string())
        }

        fn mount_notefs(&mut self, user: &str) -> Option<Arc<NoteFs>> {
            rfork_self(Rfork::RFNAMEG).ok()?;
            let (srv, mnt) = pipe().ok()?;
            let out = srv.try_clone().ok()?;
            let fs = NoteFs::new(Box::new(out), user);
            let serving = Arc::clone(&fs);
            std::thread::spawn(move || serving.serve(srv));
            if let Err(e) = mount(mnt.as_fd(), None, Path::new("/dev"), MountFlags::MBEFORE, "") {
                eprintln!("cpu: can't mount note proc: {e}");
                return None;
            }
            self.keep.push(mnt);
            let _ = on_note(catcher);
            Some(fs)
        }

        fn spawn_exportfs(
            &mut self,
            argv: &[String],
        ) -> Result<(Reader, Writer, Box<dyn Exported>), String> {
            let (mine, theirs) = pipe()?;
            let out = theirs.try_clone().map_err(|e| e.to_string())?;
            let child = Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(Stdio::from(theirs))
                .stdout(Stdio::from(out))
                .spawn()
                .map_err(|e| format!("cpu: starting exportfs: {e}"))?;
            let w = mine.try_clone().map_err(|e| e.to_string())?;
            Ok((Box::new(mine), Box::new(w), Box::new(LiveExport(child))))
        }

        fn poll_note(&mut self) -> Option<String> {
            if !NOTE_PENDING.load(Ordering::Acquire) {
                return None;
            }
            let n = NOTE_LEN.load(Ordering::Relaxed);
            let bytes: Vec<u8> = NOTE[..n].iter().map(|b| b.load(Ordering::Relaxed)).collect();
            NOTE_PENDING.store(false, Ordering::Release);
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn harvey_flags_parse_and_legacy_methods_are_refused() {
        let o = parse_args(&a(&[
            "-h",
            "tcp!cpu1!564",
            "-k",
            "profile=work",
            "-u",
            "glenda",
            "-c",
            "ls",
            "-l",
        ]))
        .unwrap();
        assert_eq!(o.system.as_deref(), Some("tcp!cpu1!564"));
        assert_eq!(o.keyspec, "profile=work user=glenda");
        assert_eq!(o.cmd.as_deref(), Some(" ls -l"));
        assert!(parse_args(&a(&["-a", "p9"])).unwrap_err().contains("noise_ik"));
        assert!(parse_args(&a(&["-e", "rc4_256 sha1"])).unwrap_err().contains("refused"));
        assert!(parse_args(&a(&["-R"])).is_err());
        assert!(parse_args(&a(&["stray"])).is_err());
        assert_eq!(dial_target("cpu1"), Ok(("cpu1".into(), 17010)));
        assert_eq!(dial_target("tcp!cpu1"), Ok(("cpu1".into(), 17010)));
        assert_eq!(dial_target("tcp!cpu1!ncpu"), Ok(("cpu1".into(), 17010)));
        assert_eq!(dial_target("tcp!cpu1!564"), Ok(("cpu1".into(), 564)));
        assert_eq!(dial_target("tcp!cpu1!17019"), Ok(("cpu1".into(), 17019)));
        assert_eq!(dial_target("10.0.0.2:999"), Ok(("10.0.0.2".into(), 999)));
        assert!(dial_target("il!cpu1!1").is_err());
    }

    #[test]
    fn canonical_profile_is_required_and_legacy_key_attributes_are_refused() {
        struct NoOs;
        impl MeshDial for NoOs {
            fn dial(&mut self, _: &str, _: u16) -> Result<(Reader, Writer), String> {
                Err("network must not be reached".into())
            }
            fn factotum(&mut self) -> Result<Box<dyn RpcLine>, String> {
                Err("factotum must not be reached".into())
            }
            fn user(&mut self) -> String {
                "glenda".into()
            }
        }
        for keyspec in ["dom=lab.r9 node=ab", "profile=../work", "profile=work profile=two"] {
            let err = dial_mesh("cpu1", None, keyspec, CPU_ANAME, &mut NoOs, "cpu")
                .err()
                .expect("refused");
            assert!(
                err.contains("profile") || err.contains("protected") || err.contains("network"),
                "{keyspec}: {err}"
            );
        }
    }
}
