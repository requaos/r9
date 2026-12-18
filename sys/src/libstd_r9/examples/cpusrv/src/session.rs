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
//!
//! A `Tauth` naming [`EXPORT_ANAME`] is an import instead
//! (`.planning/desktop-milestone/IMPORT-MESH-DESIGN.md`): the same identity
//! checks under the import group, the caller's namespace, and
//! `exportfs -r <tree>` serving the importer's sealed requests.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use meshsession::LiveCrl;
use meshsession::crl::Watch;

use crypto::lane::Direction;
use r9_9p::{Msg, NOTAG, read_message, write_message};
use r9term_proto::handshake::ReverseTermSession;
use r9term_proto::mux::{SealedAeadMux, read_lane_frame, write_lane_frame};

use crate::bootstrap_srv::{FactotumRpc, Phase1Outcome, run_responder};
use crate::client::Exported;
use crate::gen1_bridge::{ActiveCapEntry, verify_active_cap_entry};
use crate::pump::{
    Admit, Hangup, NotePoster, Pump, Reader, Writer, checked_server_pump, plain_frame,
    relay_requests,
};
use crate::sealed_session::{ReverseCutover, SealedCpuSession};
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
    /// Start exportfs with `argv`, its 0 and 1 the returned pipe end.
    fn spawn_exportfs(
        &mut self,
        argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn Exported>), String>;
}

/// The attach name of an import; `/mnt/export/<tree>` attaches `<tree>`.
pub const EXPORT_ANAME: &str = "/mnt/export";

/// The `Tauth` anames a cpusrv session answers.
pub const SERVICE_ANAMES: &[&str] = &["/mnt/cpu", "cpu", EXPORT_ANAME];

/// The daemon's settings for one session.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub domain: String,
    pub max_msize: u32,
    pub required_groups: u64,
    /// The groups an importer must carry; 0 exports nothing.
    pub import_groups: u64,
    /// exportfs `-P`: the server's patterns narrowing every export.
    pub export_patterns: Option<String>,
    pub epoch: u16,
    /// How often a running session re-reads the domain CRL.
    pub crl_poll: Duration,
}

/// The group gate of the service `aname` names: cpu's `required_groups`,
/// or the import group, which cpu access does not stand in for.
pub fn service_gate(aname: &str, groups: u64, cfg: &SessionConfig) -> Result<(), String> {
    if aname == EXPORT_ANAME {
        if cfg.import_groups == 0 {
            return Err("Eperm: this cpusrv exports nothing (no import_groups=)".into());
        }
        if groups & cfg.import_groups != cfg.import_groups {
            return Err("Eperm: caller MeshCert lacks the import group".into());
        }
    } else if groups & cfg.required_groups != cfg.required_groups {
        return Err("Eperm: caller MeshCert lacks the cpu_access group".into());
    }
    Ok(())
}

/// The tree an export attach names: `/mnt/export` is `/`, and
/// `/mnt/export/a/b` is `/a/b`; `.`, `..` and empty elements are refused.
pub fn export_tree(aname: &str) -> Result<String, String> {
    let rest = match aname.strip_prefix(EXPORT_ANAME) {
        Some("") | Some("/") => return Ok("/".into()),
        Some(rest) if rest.starts_with('/') => &rest[1..],
        _ => return Err(format!("import: attach {aname}: not under {EXPORT_ANAME}")),
    };
    if rest.split('/').any(|e| e.is_empty() || e == "." || e == "..") {
        return Err(format!("import: attach {aname}: not a clean tree"));
    }
    Ok(format!("/{rest}"))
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

pub(crate) struct Checks {
    pub admit: Admit,
    pub watch: Box<dyn FnOnce(Hangup) -> Watch>,
    pub certified: bool,
}

impl Checks {
    fn legacy(
        crl: Arc<LiveCrl>,
        caller: meshsession::MeshIdentity,
        cap: ActiveCapEntry,
        every: Duration,
    ) -> Self {
        let verifier = crl.clone();
        Self {
            admit: Arc::new(move || verify_active_cap_entry(&*verifier, &cap).is_some()),
            watch: Box::new(move |end| meshsession::crl::watch(crl, caller, every, move || end())),
            certified: false,
        }
    }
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
        SERVICE_ANAMES,
        cfg.max_msize,
        0,
        cfg.epoch,
        true,
        Some(&crl),
    )?;
    service_gate(&outcome.aname, outcome.identity.groups_mask, cfg)?;
    if outcome.aname == EXPORT_ANAME {
        return start_export(conn, outcome, cfg, crl, os, &me);
    }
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
    let checks = Checks::legacy(crl, caller, cut.cap, cfg.crl_poll);
    finish_cpu(conn, cut, checks, os)
}

pub(crate) fn finish_cpu<O: SessionOs, C>(
    conn: Duplex,
    cut: ReverseCutover<C>,
    checks: Checks,
    os: &mut O,
) -> Result<Running, String> {
    let user = cut.uname.clone();
    if !(checks.admit)() {
        return Err("revoked before namespace".into());
    }
    if let Err(e) = os.newns(&user) {
        if checks.certified {
            return Err(format!("newns {user}: {e}"));
        }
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
    let pump = checked_server_pump(
        cut.mux,
        cut.expected_term_cap,
        conn_r,
        conn_w,
        pipe_r,
        pipe_w,
        Arc::clone(&checks.admit),
        Arc::clone(&poster),
    );
    let hangup = Arc::clone(&pump.hangup);
    let watch = (checks.watch)(Arc::new(move || {
        hangup();
        if let Some(close) = &close {
            close();
        }
    }));
    os.mount_term(end).map_err(|e| format!("mount /mnt/term: {e}"))?;
    for (src, dst, flag) in TERM_BINDS {
        if os.exists(src)
            && let Err(e) = os.bind(src, dst, *flag)
        {
            os.warn(&format!("bind {src} {dst}: {e}"));
        }
    }
    if let Err(e) = os.nolegacy() {
        if checks.certified {
            return Err(format!("RFNOLEGACY: {e}"));
        }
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
    if checks.certified && !(checks.admit)() {
        (pump.hangup)();
        return Err("revoked before shell".into());
    }
    let shell = os.spawn_shell(&spec)?;
    shell_pid.store(shell.pid(), Ordering::SeqCst);
    if checks.certified && !(checks.admit)() {
        poster("hangup");
        return Err("revoked during shell launch".into());
    }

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

/// exportfs's process as the session's [`Shell`]: killed once the sealed
/// channel has gone, so the session ends with it.
struct ExportShell {
    child: Box<dyn Exported>,
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl Shell for ExportShell {
    fn pid(&self) -> u32 {
        0
    }
    fn wait(&mut self) -> Result<i32, String> {
        loop {
            if let Some(status) = self.child.try_wait() {
                return Ok(status);
            }
            if self.done.load(Ordering::SeqCst) {
                self.child.kill();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A 9P string, as an `Rerror` body carries it.
fn rerror_body(why: &str) -> Vec<u8> {
    let b = why.as_bytes();
    let n = b.len().min(u16::MAX as usize);
    let mut out = (n as u16).to_le_bytes().to_vec();
    out.extend_from_slice(&b[..n]);
    out
}

/// The export session: the caller's namespace, the opening attach's tree
/// checked there, and `exportfs -r <tree>` behind the sealed lanes.
fn start_export<O: SessionOs>(
    conn: Duplex,
    outcome: Phase1Outcome,
    cfg: &SessionConfig,
    crl: Arc<LiveCrl>,
    os: &mut O,
    me: &str,
) -> Result<Running, String> {
    let user = outcome.uname.clone();
    let id = outcome.identity;
    let caller = meshsession::MeshIdentity {
        uname: user.clone(),
        principal_uid: id.principal_uid,
        leaf_serial: id.leaf_serial,
        delegated_parent_serial: id.delegated_parent_serial,
        delegated_parent_uid: id.delegated_parent_uid,
        ..Default::default()
    };
    let cap_word = outcome.peer.cap.clone();
    if user != me && cap_word.is_empty() {
        return Err(format!("{user}: sessions here run as {me}; no capability to become {user}"));
    }
    let msize = outcome.negotiated_msize;
    let mux = SealedAeadMux::bootstrap(
        &outcome.session_secret,
        &outcome.h0,
        Direction::ServerToClient,
        Direction::ClientToServer,
        msize,
        false,
    );
    drop(outcome);
    let cap = ActiveCapEntry::from(&id);
    let session = ReverseTermSession {
        mux,
        cpu_session_id: 0,
        server_epoch: id.server_epoch,
        peer_node_id: id.peer_node_id,
        identity: r9term_proto::handshake::TerminalIdentity::Legacy {
            uid: id.principal_uid,
            groups: id.groups_mask,
        },
        expected_term_cap: id.cap_token,
        term_attached: false,
    };

    if user != me {
        os.capuse(&cap_word).map_err(|e| format!("capuse {user}: {e}"))?;
    }
    let checks = Checks::legacy(crl, caller, cap, cfg.crl_poll);
    finish_export(conn, session, user, checks, os, cfg.export_patterns.as_deref(), None)
}

pub(crate) fn finish_export<O: SessionOs>(
    mut conn: Duplex,
    mut session: ReverseTermSession,
    user: String,
    checks: Checks,
    os: &mut O,
    patterns: Option<&str>,
    root: Option<&str>,
) -> Result<Running, String> {
    let msize = session.mux.negotiated_msize();
    if !(checks.admit)() {
        return Err("revoked before namespace".into());
    }
    os.newns(&user).map_err(|e| format!("newns {user}: {e}"))?;

    let mut buf = vec![0u8; msize as usize];
    let (lane, n) = read_lane_frame(&mut conn, &mut buf, msize)
        .map_err(|e| format!("import attach: {e:?}"))?
        .ok_or("import: the caller hung up before its attach")?;
    let (tag, attach) = {
        let req = session
            .open_inbound_request(lane, &mut buf[..n])
            .map_err(|e| format!("import attach: {e:?}"))?
            .ok_or("import: no attach")?;
        if req.opcode != 104 {
            return Err("import: the first request is not an attach".into());
        }
        (req.tag, req.body.to_vec())
    };
    let refuse = |session: &mut ReverseTermSession, conn: &mut Duplex, why: String| {
        let mut out = vec![0u8; msize as usize];
        if let Ok(n) = session.seal_outbound_reply(lane, 107, tag, &rerror_body(&why), &mut out) {
            let _ = write_lane_frame(conn, lane, &out[..n]);
        }
        Err::<Running, String>(why)
    };
    let aname = match attach_names(&attach) {
        Some((name, a)) if !checks.certified || name == user || name.is_empty() => a,
        Some(_) => return refuse(&mut session, &mut conn, "import: wrong user".into()),
        None => return refuse(&mut session, &mut conn, "import: malformed attach".into()),
    };
    let tree = match export_tree(&aname) {
        Ok(t) => t,
        Err(e) => return refuse(&mut session, &mut conn, e),
    };
    if checks.certified && (root != Some(tree.as_str()) || tree.contains('\0')) {
        return refuse(&mut session, &mut conn, "import: tree not authorized".into());
    }
    if !os.exists(&tree) {
        return refuse(&mut session, &mut conn, format!("import: {tree}: does not exist"));
    }
    if !(checks.admit)() {
        return refuse(&mut session, &mut conn, "import: revoked".into());
    }
    if let Err(e) = os.nolegacy() {
        if checks.certified {
            return Err(format!("RFNOLEGACY: {e}"));
        }
        os.warn(&format!("RFNOLEGACY: {e}"));
    }

    let local_msize = msize.saturating_sub(80);
    let mut argv = vec![
        "/bin/exportfs".to_string(),
        "-r".into(),
        tree.clone(),
        "-m".into(),
        local_msize.to_string(),
    ];
    if let Some(p) = patterns {
        argv.extend(["-P".to_string(), p.to_string()]);
    }
    let (mut er, mut ew, mut child) = os.spawn_exportfs(&argv)?;
    let versioned = (|| -> Result<(), String> {
        let tv = Msg::Tversion { tag: NOTAG, msize: local_msize, version: b"9P2000".to_vec() }
            .to_vec()
            .ok_or("tversion")?;
        write_message(&mut ew, &tv).map_err(|e| e.to_string())?;
        let reply =
            read_message(&mut er, 65_536).map_err(|e| e.to_string())?.ok_or("exportfs hung up")?;
        match Msg::decode(&reply) {
            Some((Msg::Rversion { .. }, _)) => {}
            _ => return Err("exportfs refused the version".into()),
        }
        if checks.certified && !(checks.admit)() {
            return Err("revoked before attach".into());
        }
        let plain = plain_frame(104, tag, &attach).map_err(|e| format!("{e:?}"))?;
        write_message(&mut ew, &plain).map_err(|e| e.to_string())
    })();
    if let Err(e) = versioned {
        child.kill();
        return refuse(&mut session, &mut conn, format!("import: exportfs {tree}: {e}"));
    }

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let closed: Hangup = Arc::new(move || flag.store(true, Ordering::SeqCst));
    let Duplex { r: conn_r, w: conn_w, close } = conn;
    let pump = relay_requests(
        session,
        conn_r,
        conn_w,
        er,
        ew,
        checks.admit,
        Some((tag, lane)),
        Arc::clone(&closed),
    );
    let hangup = Arc::clone(&pump.hangup);
    let watch = (checks.watch)(Arc::new(move || {
        hangup();
        closed();
        if let Some(close) = &close {
            close();
        }
    }));
    Ok(Running { shell: Box::new(ExportShell { child, done }), pump, user, argv, watch })
}

/// A `Tattach` body's aname: fid, afid, uname, aname.
fn attach_names(body: &[u8]) -> Option<(String, String)> {
    let s = |at: usize| -> Option<(String, usize)> {
        let n = u16::from_le_bytes([*body.get(at)?, *body.get(at + 1)?]) as usize;
        let text = body.get(at + 2..at + 2 + n)?;
        Some((String::from_utf8(text.to_vec()).ok()?, at + 2 + n))
    };
    let (user, at) = s(8)?;
    let (aname, end) = s(at)?;
    (end == body.len()).then_some((user, aname))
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

        fn spawn_exportfs(
            &mut self,
            argv: &[String],
        ) -> Result<(Reader, Writer, Box<dyn Exported>), String> {
            let (a, b) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
            let theirs = File::from(OwnedFd::from(b));
            let out = theirs.try_clone().map_err(|e| e.to_string())?;
            let child = Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(Stdio::from(theirs))
                .stdout(Stdio::from(out))
                .spawn()
                .map_err(|e| format!("exec exportfs: {e}"))?;
            let mine = File::from(OwnedFd::from(a));
            let w = mine.try_clone().map_err(|e| e.to_string())?;
            Ok((Box::new(mine), Box::new(w), Box::new(LiveExport(child))))
        }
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
}
