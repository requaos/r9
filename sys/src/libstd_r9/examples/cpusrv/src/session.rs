//! One cpu session on the server, end to end: Harvey cpu.c's `remoteside`
//! inside the mesh channel.
//!
//! Phase 1 authenticates the caller through factotum (Noise_IKpsk2, the
//! domain's MeshCert), Phase 2 takes the clone ctl (the `!cmd` and
//! directory strings), and after the generation-1 cutover the session
//! does what `remoteside` does: the user's namespace (`newns`), `service=cpu`,
//! `$user` and `$home`, the working directory (or `$home` and a
//! `failed to chdir` line), `/mnt/term` mounted from the sealed pipe, the
//! terminal's devices bound in, `/mnt/term/dev/cons` as the shell's 0, 1
//! and 2, notes read from `/mnt/term/dev/cpunote` and posted to the
//! shell, and `rc -lc cmd` or `rc -li`.  The process's own effects go
//! through [`SessionOs`], which a test replaces.
//!
//! The domain CRL ([`LiveCrl`]) admits the session (a stale CRL refuses it),
//! checks every relayed frame, and is re-read every
//! [`SessionConfig::crl_poll`]; a revocation of the caller hangs the
//! session up: the sealed channel closes and the shell gets `hangup`.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use meshsession::LiveCrl;
use meshsession::crl::Watch;

use crate::bootstrap_srv::{CPU_ANAMES, FactotumRpc, run_responder};
use crate::pump::{Hangup, NotePoster, Pump, Reader, Writer, start_server_pump};
use crate::sealed_session::SealedCpuSession;
use crate::session_spec::shell_launch;

/// A bind's place among what is there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindFlag {
    Replace,
    Before,
    After,
    ReplaceCreate,
}

/// The binds a session makes once `/mnt/term` is mounted: the terminal's
/// devices before the server's (`bind -b /mnt/term/dev /dev`), its window
/// system over `/mnt/wsys`, and the r9term phone's tree on `/n/android`.
/// Each is made only when its source exists.
pub const TERM_BINDS: &[(&str, &str, BindFlag)] = &[
    ("/mnt/term/dev", "/dev", BindFlag::Before),
    ("/mnt/term/mnt/wsys", "/mnt/wsys", BindFlag::Replace),
    ("/mnt/term/android", "/n/android", BindFlag::ReplaceCreate),
];

/// Posts a note to a pid.
pub type PidNotePoster = Arc<dyn Fn(u32, &str) + Send + Sync>;

/// How the shell is started.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellSpec {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: String,
    /// A line the shell's output sees first (cpu.c's `failed to chdir`).
    pub banner: Option<String>,
}

/// A started shell.
pub trait Shell {
    fn pid(&self) -> u32;
    /// The exit status.
    fn wait(&mut self) -> Result<i32, String>;
}

/// What a session does to its process and name space.
pub trait SessionOs {
    /// The local end of the `/mnt/term` pipe that the kernel mounts.
    type Mountable;
    /// The user this process runs as.
    fn current_user(&mut self) -> String;
    /// Become another user: write factotum's capability to `#¤/capuse`.
    fn capuse(&mut self, cap: &str) -> Result<(), String>;
    /// `newns(user, "/lib/namespace")`.
    fn newns(&mut self, user: &str) -> Result<(), String>;
    /// A bidirectional pipe: the bridge's reader and writer, and the end to mount.
    fn pipe(&mut self) -> Result<(Reader, Writer, Self::Mountable), String>;
    /// Mount `end` on `/mnt/term` (`MREPL|MCREATE`, aname "").
    fn mount_term(&mut self, end: Self::Mountable) -> Result<(), String>;
    fn exists(&mut self, path: &str) -> bool;
    fn bind(&mut self, src: &str, dst: &str, flag: BindFlag) -> Result<(), String>;
    /// `rfork(RFNOLEGACY)`.
    fn nolegacy(&mut self) -> Result<(), String>;
    /// Write a staged command file at mode 0700.
    fn stage(&mut self, path: &str, text: &str) -> Result<(), String>;
    /// Start the shell on `/mnt/term/dev/cons`.
    fn spawn_shell(&mut self, spec: &ShellSpec) -> Result<Box<dyn Shell>, String>;
    /// `/mnt/term/dev/cpunote`, open for reading, when the terminal serves one.
    fn note_reader(&mut self) -> Option<Reader>;
    /// Posts a note to a pid's note group (or the pid, without `notepg`).
    fn note_poster(&mut self) -> PidNotePoster;
    /// Something worth saying about the session that does not stop it.
    fn warn(&mut self, line: &str);
}

/// The daemon's settings for one session.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub domain: String,
    pub max_msize: u32,
    pub required_groups: u64,
    pub epoch: u16,
    /// How often a running session re-reads the domain CRL.
    pub crl_poll: Duration,
}

/// A reader and a writer as one conversation, and how to close it.
pub struct Duplex {
    pub r: Reader,
    pub w: Writer,
    /// Hang the call up (a revoked session); `None` leaves it to the exit.
    pub close: Option<Hangup>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.r.read(buf)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// The running session: its shell and pumps.
pub struct Running {
    pub shell: Box<dyn Shell>,
    pub pump: Pump,
    pub user: String,
    pub argv: Vec<String>,
    /// The revocation watch over the caller.
    pub watch: Watch,
}

/// Run the bootstraps and start the session; [`Running::shell`] is the
/// shell to wait for.
pub fn start_session<O: SessionOs, F: FactotumRpc>(
    mut conn: Duplex,
    factotum: &mut F,
    cfg: &SessionConfig,
    crl: Arc<LiveCrl>,
    os: &mut O,
    now_unix: u64,
) -> Result<Running, String> {
    let me = os.current_user();
    let outcome = run_responder(
        &mut conn,
        factotum,
        &cfg.domain,
        CPU_ANAMES,
        cfg.max_msize,
        cfg.required_groups,
        cfg.epoch,
        true,
        Some(&crl),
    )?;
    let user = outcome.uname.clone();
    let caller = meshsession::MeshIdentity {
        uname: user.clone(),
        principal_uid: outcome.identity.principal_uid,
        leaf_serial: outcome.identity.leaf_serial,
        delegated_parent_serial: outcome.identity.delegated_parent_serial,
        delegated_parent_uid: outcome.identity.delegated_parent_uid,
        ..Default::default()
    };
    // A CPU server's hostowner is the machine: the caller is switched in
    // with factotum's capability for the directory's name.
    let cap = outcome.peer.cap.clone();
    if user != me && cap.is_empty() {
        return Err(format!("{user}: sessions here run as {me}; no capability to become {user}"));
    }
    let cut = SealedCpuSession::new(outcome)
        .run_phase2(&mut conn, &*crl, now_unix)
        .map_err(|e| format!("phase 2: {e:?}"))?;

    if user != me {
        os.capuse(&cap).map_err(|e| format!("capuse {user}: {e}"))?;
    }
    if let Err(e) = os.newns(&user) {
        os.warn(&format!("newns {user}: {e}"));
    }
    let home = format!("/usr/{user}");
    let (dir, banner) = match cut.dir.as_deref() {
        None => (home.clone(), None),
        Some(d) if os.exists(d) => (d.to_string(), None),
        Some(d) => (home.clone(), Some(format!("cpu: failed to chdir to '{d}'\n"))),
    };

    let (pipe_r, pipe_w, end) = os.pipe()?;
    let shell_pid = Arc::new(AtomicU32::new(0));
    let post = os.note_poster();
    let pid = Arc::clone(&shell_pid);
    let poster: NotePoster = Arc::new(move |note: &str| {
        let pid = pid.load(Ordering::SeqCst);
        if pid != 0 {
            post(pid, note);
        }
    });
    let Duplex { r: conn_r, w: conn_w, close } = conn;
    let pump = start_server_pump(
        cut.mux,
        cut.cap,
        cut.expected_term_cap,
        conn_r,
        conn_w,
        pipe_r,
        pipe_w,
        Arc::clone(&crl),
        Arc::clone(&poster),
    );
    let hangup = Arc::clone(&pump.hangup);
    let watch = meshsession::crl::watch(crl, caller, cfg.crl_poll, move || {
        hangup();
        if let Some(close) = close {
            close();
        }
    });
    os.mount_term(end).map_err(|e| format!("mount /mnt/term: {e}"))?;
    for (src, dst, flag) in TERM_BINDS {
        if os.exists(src)
            && let Err(e) = os.bind(src, dst, *flag)
        {
            os.warn(&format!("bind {src} {dst}: {e}"));
        }
    }
    if let Err(e) = os.nolegacy() {
        os.warn(&format!("RFNOLEGACY: {e}"));
    }

    let launch = shell_launch(cut.cpu_session_id, cut.cmd.as_deref());
    if let Some((path, text)) = &launch.staged {
        os.stage(path, text)?;
    }
    let spec = ShellSpec {
        argv: launch.argv.clone(),
        env: vec![
            ("service".into(), "cpu".into()),
            ("user".into(), user.clone()),
            ("home".into(), home),
        ],
        dir,
        banner,
    };
    let shell = os.spawn_shell(&spec)?;
    shell_pid.store(shell.pid(), Ordering::SeqCst);

    if let Some(mut notes) = os.note_reader() {
        let poster = Arc::clone(&poster);
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            loop {
                match notes.read(&mut buf) {
                    Ok(n) if n > 0 => poster(&String::from_utf8_lossy(&buf[..n])),
                    _ => {
                        poster("hangup");
                        return;
                    }
                }
            }
        });
    }
    Ok(Running { shell, pump, user, argv: launch.argv, watch })
}

#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub mod live {
    //! The running process's [`SessionOs`].

    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{MountFlags, bind, mount};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    use r9_cmdlib::auth::Identity;
    use r9_cmdlib::auth::live::LiveIdentity;

    /// The live session process.
    #[derive(Default)]
    pub struct LiveSession {
        mounted: Vec<File>,
    }

    struct LiveShell(Child);

    impl Shell for LiveShell {
        fn pid(&self) -> u32 {
            self.0.id()
        }
        fn wait(&mut self) -> Result<i32, String> {
            self.0.wait().map(|s| s.code().unwrap_or(1)).map_err(|e| e.to_string())
        }
    }

    fn cons(write: bool) -> Result<File, String> {
        OpenOptions::new()
            .read(!write)
            .write(write)
            .open("/mnt/term/dev/cons")
            .map_err(|e| format!("{}: {e}", if write { "open stdout" } else { "open stdin" }))
    }

    impl SessionOs for LiveSession {
        type Mountable = File;

        fn current_user(&mut self) -> String {
            std::fs::read_to_string("#c/user").map(|s| s.trim().to_string()).unwrap_or_default()
        }

        fn capuse(&mut self, cap: &str) -> Result<(), String> {
            LiveIdentity.capuse(cap)
        }

        fn newns(&mut self, user: &str) -> Result<(), String> {
            LiveIdentity.newns(user, None)
        }

        fn pipe(&mut self) -> Result<(Reader, Writer, File), String> {
            let (a, b) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
            let bridge = File::from(OwnedFd::from(a));
            let writer = bridge.try_clone().map_err(|e| e.to_string())?;
            Ok((Box::new(bridge), Box::new(writer), File::from(OwnedFd::from(b))))
        }

        fn mount_term(&mut self, end: File) -> Result<(), String> {
            let flags = MountFlags::MREPL.union(MountFlags::MCREATE);
            mount(end.as_fd(), None, Path::new("/mnt/term"), flags, "")
                .map_err(|e| e.to_string())?;
            self.mounted.push(end);
            Ok(())
        }

        fn exists(&mut self, path: &str) -> bool {
            std::fs::metadata(path).is_ok()
        }

        fn bind(&mut self, src: &str, dst: &str, flag: BindFlag) -> Result<(), String> {
            let flags = match flag {
                BindFlag::Replace => MountFlags::MREPL,
                BindFlag::Before => MountFlags::MBEFORE,
                BindFlag::After => MountFlags::MAFTER,
                BindFlag::ReplaceCreate => MountFlags::MREPL.union(MountFlags::MCREATE),
            };
            bind(Path::new(src), Path::new(dst), flags).map_err(|e| e.to_string())
        }

        fn nolegacy(&mut self) -> Result<(), String> {
            crate::namespace_spawn::enter_nolegacy().map_err(|e| e.to_string())
        }

        fn stage(&mut self, path: &str, text: &str) -> Result<(), String> {
            use std::os::r9::fs::OpenOptionsExt;
            if let Some(dir) = Path::new(path).parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut f = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o700)
                .open(path)
                .map_err(|e| format!("{path}: {e}"))?;
            f.write_all(text.as_bytes()).map_err(|e| format!("{path}: {e}"))
        }

        fn spawn_shell(&mut self, spec: &ShellSpec) -> Result<Box<dyn Shell>, String> {
            let stdin = cons(false)?;
            let mut stdout = cons(true)?;
            let stderr = stdout.try_clone().map_err(|e| e.to_string())?;
            if let Some(banner) = &spec.banner {
                let _ = stdout.write_all(banner.as_bytes());
            }
            let child = Command::new(&spec.argv[0])
                .args(&spec.argv[1..])
                .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .current_dir(&spec.dir)
                .stdin(Stdio::from(stdin))
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr))
                .spawn()
                .map_err(|e| format!("exec shell: {e}"))?;
            Ok(Box::new(LiveShell(child)))
        }

        fn note_reader(&mut self) -> Option<Reader> {
            File::open("/mnt/term/dev/cpunote").ok().map(|f| Box::new(f) as Reader)
        }

        fn note_poster(&mut self) -> PidNotePoster {
            Arc::new(|pid, note| {
                let group = format!("/proc/{pid}/notepg");
                let path =
                    if Path::new(&group).exists() { group } else { format!("/proc/{pid}/note") };
                let _ = std::fs::write(path, note.as_bytes());
            })
        }

        fn warn(&mut self, line: &str) {
            eprintln!("cpusrv: {line}");
        }
    }
}
