//! `aux/listen` and `listen1`: announce on `/net` and run a program for
//! each call with the call on its descriptors 0, 1 and 2 (the donor's
//! cmd/aux/listen.c and cmd/listen1.c over libc's announce.c).
//!
//! The donor forks per call under `RFFDG|RFPROC|RFNOWAIT|RFENVG|RFNAMEG|
//! RFNOTEG`, binds the call's data file over `/dev/cons`, dups it onto
//! 0/1/2, closes the rest and execs.  Here `Command::spawn` is that fork:
//! r9's std forks under `RFFDG|RFNAMEG|RFENVG|RFNOTEG`, closes every
//! descriptor but 0/1/2, and a waiter reaps the child.  The bind needs the
//! child's own name space, so the child is this image again in its
//! [`CALL`] mode, which binds and then execs the service (the way
//! coreutils' mntgen detaches its server).  `aux/listen`'s detached
//! announce loops are this image in [`DIR`] and [`SERVE`] modes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::cli::Args;

/// The donor's `NAMELEN`: a service name's bound.
const NAMELEN: usize = 64;

/// The hidden mode that binds the call's data file over `/dev/cons` and
/// execs the service: `--call <ndir> <bin-retry 0|1> <prog> [args…]`.
pub const CALL: &str = "--call";
/// `aux/listen`'s detached `listendir`: `--dir <protodir> <srvdir>
/// <trusted 0|1> <quiet 0|1> <immutable 0|1> [namespace]`.
pub const DIR: &str = "--dir";
/// One announcement's loop: `--serve <protodir> <srvdir> <dialstring>
/// <quiet 0|1>`.
pub const SERVE: &str = "--serve";

const LISTEN_USAGE: &str =
    "usage: aux/listen [-q] [-n namespace] [-d servdir] [-t trustdir] [proto]";
const LISTEN1_USAGE: &str = "usage: listen1 [-tv] address cmd args...";

// ---------------------------------------------------------------------------
// Dial strings (libc 9sys/announce.c)
// ---------------------------------------------------------------------------

/// `[/netdir/]proto!rest` split into the network directory (`/net` by
/// default) and the address cs is asked about.
pub fn split_netdir(addr: &str) -> Result<(String, String), String> {
    let bang = addr.find('!').ok_or_else(|| format!("bad dial string: {addr}"))?;
    if !addr.starts_with('/') {
        return Ok(("/net".into(), addr.into()));
    }
    let slash = addr[..bang].rfind('/').filter(|&i| i > 0);
    match slash {
        Some(i) => Ok((addr[..i].into(), addr[i + 1..].into())),
        None => Err(format!("bad dial string: {addr}")),
    }
}

/// `identtrans`: no cs, so the clone is `netdir/proto/clone` and the
/// address is what follows the protocol.
pub fn ident_trans(netdir: &str, addr: &str) -> (String, String) {
    let (proto, rest) = addr.split_once('!').unwrap_or((addr, ""));
    (format!("{netdir}/{proto}/clone"), rest.into())
}

/// `nettrans`'s reading of cs's answer, `/net/tcp/clone *!564`: the clone
/// re-rooted at `netdir`, and the address.
pub fn cs_trans(netdir: &str, reply: &str) -> Option<(String, String)> {
    let reply = reply.lines().next()?.trim();
    let (path, naddr) = reply.split_once(' ')?;
    let rel = match path.strip_prefix('/') {
        Some(rest) => rest.split_once('/').map_or(path, |(_, tail)| tail),
        None => path,
    };
    Some((format!("{netdir}/{rel}"), naddr.trim().into()))
}

/// The directory a conversation number names beside `dir`'s:
/// `/net/tcp/3` and `5` give `/net/tcp/5`.
pub fn sibling(dir: &str, number: &str) -> String {
    let base = dir.rsplit_once('/').map_or("", |(base, _)| base);
    format!("{base}/{}", number.trim())
}

/// `nettrans`: ask `netdir/cs`, or translate by identity when there is
/// none.  r9's own cs answered `net!host!port` lines with no clone path;
/// such an answer is taken by identity too.
fn nettrans(addr: &str) -> io::Result<(String, String)> {
    let (netdir, rest) = split_netdir(addr).map_err(io::Error::other)?;
    let Ok(mut cs) = OpenOptions::new().read(true).write(true).open(format!("{netdir}/cs")) else {
        return Ok(ident_trans(&netdir, &rest));
    };
    verb(&mut cs, &rest)?;
    cs.seek(SeekFrom::Start(0))?;
    let mut buf = [0u8; 255];
    let n = cs.read(&mut buf)?;
    if n == 0 {
        return Err(io::Error::other(format!("cs: no translation for {addr}")));
    }
    let reply = String::from_utf8_lossy(&buf[..n]);
    Ok(cs_trans(&netdir, &reply).unwrap_or_else(|| ident_trans(&netdir, &rest)))
}

/// One write, as the donor's `write(ctl, …)`: a ctl verb is never split.
fn verb(file: &mut File, text: &str) -> io::Result<()> {
    let n = file.write(text.as_bytes())?;
    if n != text.len() {
        return Err(io::Error::other(format!("short write of {text:?}")));
    }
    Ok(())
}

/// The conversation number a ctl read answers.
fn number(file: &mut File) -> io::Result<String> {
    let mut buf = [0u8; 32];
    let n = file.read(&mut buf)?;
    let text = String::from_utf8_lossy(&buf[..n]).trim().to_string();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::other(format!("not a conversation number: {text:?}")));
    }
    Ok(text)
}

/// An announced conversation: the clone's descriptor is its ctl, held so
/// the conversation lives (a conversation goes with its last open file).
#[derive(Debug)]
pub struct Announced {
    pub ctl: File,
    pub dir: String,
}

/// `announce(2)`.
pub fn announce(addr: &str) -> io::Result<Announced> {
    let (clone, naddr) = nettrans(addr)?;
    let mut ctl = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&clone)
        .map_err(|e| io::Error::new(e.kind(), format!("announce opening {clone}: {e}")))?;
    let n = number(&mut ctl)?;
    let dir = sibling(&clone, &n);
    verb(&mut ctl, &format!("announce {naddr}"))
        .map_err(|e| io::Error::new(e.kind(), format!("announce writing {clone}: {e}")))?;
    Ok(Announced { ctl, dir })
}

/// `listen(2)`: wait for a call on `dir`; the new conversation's ctl and
/// directory.
pub fn listen(dir: &str) -> io::Result<(File, String)> {
    let path = format!("{dir}/listen");
    let mut nctl = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("listen opening {path}: {e}")))?;
    let n = number(&mut nctl)?;
    Ok((nctl, sibling(dir, &n)))
}

/// `accept(2)`: the call's data file (the verb's answer is ignored, as the
/// donor ignores it: TCP needs no accept).
pub fn accept(nctl: &mut File, ndir: &str) -> io::Result<File> {
    let num = ndir.rsplit('/').next().unwrap_or(ndir);
    let _ = verb(nctl, &format!("accept {num}"));
    OpenOptions::new().read(true).write(true).open(format!("{ndir}/data"))
}

/// `reject(2)`.
pub fn reject(nctl: &mut File, ndir: &str, cause: &str) {
    let num = ndir.rsplit('/').next().unwrap_or(ndir);
    let _ = verb(nctl, &format!("reject {num} {cause}"));
}

/// The first line of a conversation file, `""` when it cannot be read.
fn read_line(path: &str) -> String {
    let mut text = String::new();
    if let Ok(mut f) = File::open(path) {
        let mut buf = [0u8; 3 * NAMELEN + 4];
        if let Ok(n) = f.read(&mut buf) {
            text = String::from_utf8_lossy(&buf[..n]).into_owned();
        }
    }
    text.lines().next().unwrap_or("").to_string()
}

/// `remoteaddr`: the host part of `dir/remote`.
pub fn remote_host(dir: &str) -> String {
    let remote = read_line(&format!("{dir}/remote"));
    remote.split('!').next().unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------
// aux/listen's service directory
// ---------------------------------------------------------------------------

/// `getserv`: the service a call is for, `<proto><port>` from its local
/// address (`login` when it names none).  A name with a `/`, a leading
/// `.`, or too long for the donor's buffers is refused.
pub fn service_name(proto: &str, local: &str) -> Option<String> {
    let local = local.lines().next().unwrap_or("");
    let serv = local.split_once('!').map_or("login", |(_, s)| s);
    if serv.len() + proto.len() >= NAMELEN || serv.contains('/') || serv.starts_with('.') {
        return None;
    }
    Some(format!("{proto}{serv}"))
}

/// One entry of the service directory as `scandir` sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub len: u64,
}

/// `scandir`'s verdict on one entry: announce `protodir!*!<port>`, or (a
/// zero-length file, the donor's way of disabling a service with a bind)
/// drop it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    Add(String),
    Del(String),
}

pub fn scan_entries(proto: &str, protodir: &str, entries: &[Entry]) -> Vec<Scan> {
    entries
        .iter()
        .filter(|e| !e.dir)
        .filter_map(|e| {
            let port = e.name.strip_prefix(proto)?;
            let a = format!("{protodir}!*!{port}");
            Some(if e.len == 0 { Scan::Del(a) } else { Scan::Add(a) })
        })
        .collect()
}

/// The service directory's entries; none when it cannot be read.
pub fn service_entries(dir: &str) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some(Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                dir: meta.is_dir(),
                len: meta.len(),
            })
        })
        .collect()
}

/// `findserv`: the program for the call on `ndir`, `None` when the
/// service is unknown or its file is empty.  The service name comes back
/// either way, for the log.
pub fn findserv(proto: &str, ndir: &str, srvdir: &str) -> (Option<String>, String) {
    let Some(serv) = service_name(proto, &read_line(&format!("{ndir}/local"))) else {
        return (None, String::new());
    };
    let prog = format!("{srvdir}/{serv}");
    let live = std::fs::metadata(&prog).is_ok_and(|m| m.len() > 0);
    (live.then_some(prog), serv)
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// `aux/listen`'s flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenOpts {
    pub servdir: Option<String>,
    pub trustdir: Option<String>,
    pub namespace: Option<String>,
    pub quiet: bool,
    pub immutable: bool,
    /// The protocol directory as given (`tcp`, `/net.alt/tcp`).
    pub protodir: String,
    /// Its last element: the prefix of the service files.
    pub proto: String,
}

impl ListenOpts {
    pub fn parse(args: &[String]) -> Result<ListenOpts, String> {
        let a = Args::parse(args, "dtn")?;
        if let Some(bad) = a.operands.first().filter(|o| o.starts_with('-') && o.len() > 1) {
            return Err(format!("unknown flag {bad}"));
        }
        let mut servdir = a.value('d').map(String::from);
        let trustdir = a.value('t').map(String::from);
        if servdir.is_none() && trustdir.is_none() {
            servdir = Some("/bin/service".into());
        }
        for dir in servdir.iter().chain(trustdir.iter()) {
            if dir.len() + NAMELEN > 5 * NAMELEN {
                return Err("service directory too long".into());
            }
        }
        let protodir = match a.operands.as_slice() {
            [] => "tcp".to_string(),
            [p] => p.clone(),
            _ => return Err(LISTEN_USAGE.into()),
        };
        let proto = protodir.rsplit('/').next().unwrap_or(&protodir).to_string();
        Ok(ListenOpts {
            servdir,
            trustdir,
            namespace: a.value('n').map(String::from),
            quiet: a.has('q'),
            immutable: a.has('i'),
            protodir,
            proto,
        })
    }
}

/// `listen1`'s flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen1Opts {
    pub trusted: bool,
    pub verbose: bool,
    pub address: String,
    pub command: Vec<String>,
}

impl Listen1Opts {
    pub fn parse(args: &[String]) -> Result<Listen1Opts, String> {
        let a = Args::parse(args, "")?;
        if let Some(unknown) = flags_of(args).into_iter().find(|&c| c != 't' && c != 'v') {
            return Err(format!("unknown flag -{unknown}\n{LISTEN1_USAGE}"));
        }
        if a.operands.len() < 2 {
            return Err(LISTEN1_USAGE.into());
        }
        Ok(Listen1Opts {
            trusted: a.has('t'),
            verbose: a.has('v'),
            address: a.operands[0].clone(),
            command: a.operands[1..].to_vec(),
        })
    }
}

/// The boolean flags before the first operand.
fn flags_of(args: &[String]) -> Vec<char> {
    let mut out = Vec::new();
    for arg in args {
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
        out.extend(arg[1..].chars());
    }
    out
}

/// The hidden mode `args` asks for, and the rest.
fn hidden(args: &[String]) -> Option<(&str, &[String])> {
    let first = args.first()?.as_str();
    [CALL, DIR, SERVE].contains(&first).then(|| (first, &args[1..]))
}

fn flag(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

// ---------------------------------------------------------------------------
// Per-call supervision, reaping/backpressure, rexec handshake watchdog, and
// fd-2 isolation
// ---------------------------------------------------------------------------

/// The hard ceiling on simultaneously active per-call children per listener.
pub const MAX_CALL_CHILDREN: usize = 32;

/// The default per-call rexec handshake watchdog.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

/// The bounded sleep between reap/backpressure retries when at the cap.
pub const BACKPRESSURE_WAIT: Duration = Duration::from_millis(50);

/// How often the parent supervision thread reaps and checks watchdogs.
pub const WATCHDOG_TICK: Duration = Duration::from_millis(50);

/// Passed to rexec children: handshake timeout in milliseconds.
pub const HANDSHAKE_TIMEOUT_ENV: &str = "R9_LISTEN_HANDSHAKE_TIMEOUT_MS";

/// Passed to rexec children: file to create when the handshake completes.
pub const HANDSHAKE_MARKER_ENV: &str = "R9_LISTEN_HANDSHAKE_MARKER";

/// Parse a positive millisecond handshake timeout value.
pub fn handshake_timeout_from_value(value: Option<&str>) -> Option<Duration> {
    let ms: u64 = value?.trim().parse().ok()?;
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// The handshake timeout advertised to a per-call child, if set.
pub fn handshake_timeout_from_env() -> Option<Duration> {
    handshake_timeout_from_value(std::env::var(HANDSHAKE_TIMEOUT_ENV).ok().as_deref())
}

/// Test/operator hook selecting a restricted append-only stderr log for
/// rexec calls; unset selects the deliberate [`STDERR_SINK`].
pub const CALL_STDERR_ENV: &str = "R9_LISTEN_CALL_STDERR_LOG";

/// The deliberate sink for per-call rexec fd 2.
pub const STDERR_SINK: &str = "/dev/null";

/// Where a rexec call's process fd 2 goes. It is never the call's data file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStderr {
    /// Discard: the deliberate `/dev/null` sink.
    Sink,
    /// Append to this restricted (mode 0600 when created) log file.
    Log(String),
}

impl CallStderr {
    pub fn path(&self) -> &str {
        match self {
            CallStderr::Sink => STDERR_SINK,
            CallStderr::Log(path) => path,
        }
    }
}

pub fn call_stderr_from_value(value: Option<&str>) -> CallStderr {
    match value.map(str::trim).filter(|v| !v.is_empty() && *v != STDERR_SINK) {
        Some(path) => CallStderr::Log(path.to_string()),
        None => CallStderr::Sink,
    }
}

fn open_restricted_append(path: &str) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).append(true).create(true);
    #[cfg(all(unix, not(target_os = "r9")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(all(unix, not(target_os = "r9")))]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Open a fresh fd-2 destination for a rexec call. It is never a clone of the
/// call's network data file.
pub fn open_call_stderr(target: &CallStderr) -> io::Result<File> {
    match target {
        CallStderr::Sink => OpenOptions::new().write(true).open(STDERR_SINK),
        CallStderr::Log(path) => open_restricted_append(path),
    }
}

/// The `Stdio` wiring for a rexec call's fd 2 (kept out of the data file).
pub fn call_stderr_stdio(target: &CallStderr) -> io::Result<Stdio> {
    Ok(Stdio::from(open_call_stderr(target)?))
}

/// Whether a per-call program is the rexec server (`rexexec` or its alias).
pub fn is_rexec_program(prog: &str) -> bool {
    let base = prog.rsplit('/').find(|part| !part.is_empty()).unwrap_or(prog);
    matches!(base, "rexexec" | "hrexexec")
}

/// Whether a service directory entry names the canonical rexec port 17009.
pub fn is_rexec_service(proto: &str, serv: &str) -> bool {
    serv == format!("{proto}{}", crate::remote::exec::REXEXEC_PORT)
}

/// Per-call policy derived from the service being started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallPolicy {
    pub rexec: bool,
    pub handshake_timeout: Duration,
    pub stderr: CallStderr,
}

impl CallPolicy {
    pub fn new(rexec: bool, stderr: CallStderr) -> Self {
        Self { rexec, handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT, stderr }
    }

    pub fn rexec_policy(stderr: CallStderr) -> Self {
        Self::new(true, stderr)
    }

    pub fn for_listen1(prog: &str, stderr_value: Option<&str>) -> Self {
        let rexec = is_rexec_program(prog);
        let stderr = if rexec { call_stderr_from_value(stderr_value) } else { CallStderr::Sink };
        Self::new(rexec, stderr)
    }

    pub fn for_service(
        proto: &str,
        serv: &str,
        prog: &str,
        stderr_value: Option<&str>,
    ) -> Self {
        let rexec = is_rexec_program(prog) || is_rexec_service(proto, serv);
        let stderr = if rexec { call_stderr_from_value(stderr_value) } else { CallStderr::Sink };
        Self::new(rexec, stderr)
    }
}

/// Write the handshake-ready marker at `path` (called by the per-call rexec
/// server after authentication succeeds and before spawning its command).
pub fn mark_handshake_complete_at(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let mut file = match OpenOptions::new().write(true).append(true).create(true).open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    file.write_all(b"1").is_ok()
}

/// Child-side convenience for the rexec server: create the marker path named
/// by [`HANDSHAKE_MARKER_ENV`], disarming the listener's parent watchdog.
pub fn mark_handshake_complete() -> bool {
    match std::env::var(HANDSHAKE_MARKER_ENV) {
        Ok(path) => mark_handshake_complete_at(&path),
        Err(_) => false,
    }
}

fn private_dir_builder() -> std::fs::DirBuilder {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(all(unix, not(target_os = "r9")))]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

/// Per-listener directory of handshake-ready marker paths. The directory is
/// created 0700 under the temp directory and removed when the listener stops.
pub struct HandshakeMarkers {
    dir: PathBuf,
    next: u64,
}

impl HandshakeMarkers {
    pub fn new(label: &str) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "r9-listen-{}-{label}-{seq}",
            std::process::id()
        ));
        match private_dir_builder().create(&dir) {
            Ok(()) if dir.is_dir() => Some(Self { dir, next: 0 }),
            _ => None,
        }
    }

    /// Whether the marker directory still exists and accepts a private probe
    /// file. Spawning rexec calls fails closed when this is false.
    pub fn is_healthy(&self) -> bool {
        if !self.dir.is_dir() {
            return false;
        }
        let probe = self.dir.join(format!(".probe-{}-{}", std::process::id(), self.next));
        match OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    /// Allocate a fresh marker path, or `None` when marker health or
    /// collision checks fail.
    pub fn next_marker(&mut self) -> Option<String> {
        if !self.is_healthy() {
            return None;
        }
        let path = self.dir.join(format!("call-{}", self.next));
        if path.exists() {
            return None;
        }
        self.next += 1;
        Some(path.to_string_lossy().into_owned())
    }
}

impl Drop for HandshakeMarkers {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A child process under listener supervision.
pub trait ManagedChild {
    /// Reap the child if it has exited; `true` once no child remains.
    fn reap_if_exited(&mut self) -> bool;
    /// Post a kill to the child without blocking.
    fn kill(&mut self);
    /// Reap the child after `kill` (or its natural exit); idempotent.
    fn reap(&mut self);
}

/// Parent-side handshake watchdog configuration for one child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeWatch {
    pub timeout: Duration,
    pub marker: Option<PathBuf>,
}

/// Build the watchdog for one spawn. Rexec calls fail closed unless a fresh,
/// healthy marker path is available; other services need no watchdog.
pub fn prepare_watch(
    policy: &CallPolicy,
    marker: Option<PathBuf>,
) -> io::Result<Option<HandshakeWatch>> {
    if !policy.rexec {
        return Ok(None);
    }
    if policy.handshake_timeout.is_zero() {
        return Err(io::Error::other("rexec handshake timeout must be positive"));
    }
    let marker = marker.ok_or_else(|| io::Error::other("rexec handshake marker unavailable"))?;
    if marker.as_os_str().is_empty() {
        return Err(io::Error::other("rexec handshake marker unavailable"));
    }
    let Some(parent) = marker.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return Err(io::Error::other("rexec handshake marker directory unavailable"));
    };
    if !parent.is_dir() {
        return Err(io::Error::other("rexec handshake marker directory unavailable"));
    }
    if marker.exists() {
        return Err(io::Error::other("rexec handshake marker already exists"));
    }
    Ok(Some(HandshakeWatch { timeout: policy.handshake_timeout, marker: Some(marker) }))
}

/// Advice for the accept loop before taking the next call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capacity {
    /// A slot is free; accepting is allowed.
    Ready,
    /// At the cap: sleep for this bounded duration, reap, and retry.
    Backpressure(Duration),
}

/// Result of asking the supervisor to spawn one per-call child.
#[derive(Debug)]
pub enum SpawnResult {
    Spawned(u64),
    AtCapacity,
    Failed(io::Error),
}

struct ActiveCall<C> {
    id: u64,
    child: C,
    marker: Option<PathBuf>,
    deadline: Option<Instant>,
}

/// Accounting and lifecycle state for one listener's per-call children.
pub struct CallSupervisor<C: ManagedChild> {
    limit: usize,
    backpressure: Duration,
    next_id: u64,
    active: Vec<ActiveCall<C>>,
    reaped_total: u64,
    timed_out_total: u64,
}

impl<C: ManagedChild> CallSupervisor<C> {
    pub fn new(limit: usize) -> Self {
        Self::with_backpressure(limit, BACKPRESSURE_WAIT)
    }

    pub fn with_backpressure(limit: usize, backpressure: Duration) -> Self {
        Self {
            limit: limit.max(1),
            backpressure: if backpressure.is_zero() {
                Duration::from_millis(1)
            } else {
                backpressure
            },
            next_id: 1,
            active: Vec::new(),
            reaped_total: 0,
            timed_out_total: 0,
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn active(&self) -> usize {
        self.active.len()
    }

    pub fn at_cap(&self) -> bool {
        self.active.len() >= self.limit
    }

    pub fn reaped_total(&self) -> u64 {
        self.reaped_total
    }

    pub fn timed_out_total(&self) -> u64 {
        self.timed_out_total
    }

    pub fn handshaking(&self) -> usize {
        self.active.iter().filter(|call| call.deadline.is_some()).count()
    }

    /// Reap every finished child. Returns the number reaped.
    pub fn reap(&mut self, _now: Instant) -> usize {
        let mut reaped = 0;
        let mut index = 0;
        while index < self.active.len() {
            if self.active[index].child.reap_if_exited() {
                let call = self.active.remove(index);
                if let Some(path) = call.marker {
                    let _ = std::fs::remove_file(path);
                }
                self.reaped_total += 1;
                reaped += 1;
            } else {
                index += 1;
            }
        }
        reaped
    }

    /// Disarm watchdogs whose child created its handshake-ready marker.
    pub fn refresh_markers(&mut self) -> usize {
        let mut ready = 0;
        for call in &mut self.active {
            if call.deadline.is_none() {
                continue;
            }
            if call.marker.as_ref().is_some_and(|path| path.exists()) {
                if let Some(path) = call.marker.take() {
                    let _ = std::fs::remove_file(path);
                }
                call.deadline = None;
                ready += 1;
            }
        }
        ready
    }

    /// Mark a child's handshake complete, disarming its watchdog.
    pub fn handshake_complete(&mut self, id: u64) -> bool {
        if let Some(call) = self.active.iter_mut().find(|call| call.id == id) {
            call.deadline = None;
            if let Some(path) = call.marker.take() {
                let _ = std::fs::remove_file(path);
            }
            true
        } else {
            false
        }
    }

    /// Spawn only when below the cap. At the cap the closure is not invoked.
    pub fn spawn(
        &mut self,
        now: Instant,
        handshake: Option<HandshakeWatch>,
        spawn: impl FnOnce() -> io::Result<C>,
    ) -> SpawnResult {
        if self.active.len() >= self.limit {
            return SpawnResult::AtCapacity;
        }
        let child = match spawn() {
            Ok(child) => child,
            Err(error) => return SpawnResult::Failed(error),
        };
        let id = self.next_id;
        self.next_id += 1;
        let (deadline, marker) = match handshake {
            Some(watch) => (
                Some(now.checked_add(watch.timeout).unwrap_or(now)),
                watch.marker,
            ),
            None => (None, None),
        };
        self.active.push(ActiveCall { id, child, marker, deadline });
        SpawnResult::Spawned(id)
    }

    /// Spawn with policy-derived handshake supervision. Rexec calls refuse
    /// before invoking `spawn` when marker provisioning fails.
    pub fn spawn_guarded(
        &mut self,
        now: Instant,
        policy: &CallPolicy,
        marker: Option<PathBuf>,
        spawn: impl FnOnce() -> io::Result<C>,
    ) -> SpawnResult {
        let watch = match prepare_watch(policy, marker) {
            Ok(watch) => watch,
            Err(error) => return SpawnResult::Failed(error),
        };
        self.spawn(now, watch, spawn)
    }

    fn kill_and_reap(&mut self, mut call: ActiveCall<C>) {
        call.child.kill();
        call.child.reap();
        if let Some(path) = call.marker {
            let _ = std::fs::remove_file(path);
        }
        self.reaped_total += 1;
    }

    /// Kill, reap, and retire children whose handshake deadline passed.
    pub fn enforce_watchdog(&mut self, now: Instant) -> Vec<u64> {
        self.refresh_markers();
        let expired: Vec<u64> = self
            .active
            .iter()
            .filter(|call| call.deadline.is_some_and(|deadline| now >= deadline))
            .map(|call| call.id)
            .collect();
        for id in &expired {
            if let Some(index) = self.active.iter().position(|call| call.id == *id) {
                let call = self.active.remove(index);
                self.kill_and_reap(call);
                self.timed_out_total += 1;
            }
        }
        expired
    }

    /// One supervision tick: reap finished calls, then enforce handshakes.
    pub fn watchdog_tick(&mut self, now: Instant) -> Vec<u64> {
        self.reap(now);
        self.enforce_watchdog(now)
    }

    /// Reap finished children and report whether the next call may be accepted.
    pub fn capacity(&mut self, now: Instant) -> Capacity {
        self.reap(now);
        if self.active.len() < self.limit {
            Capacity::Ready
        } else {
            Capacity::Backpressure(self.backpressure)
        }
    }

    /// Reap and sleep in bounded backpressure slices until a slot is free.
    pub fn wait_for_slot<F, S>(&mut self, mut now: F, mut sleep: S)
    where
        F: FnMut() -> Instant,
        S: FnMut(Duration),
    {
        loop {
            match self.capacity(now()) {
                Capacity::Ready => return,
                Capacity::Backpressure(wait) => sleep(wait),
            }
        }
    }

    /// Kill and reap every active child (listener shutdown/cleanup).
    pub fn shutdown(&mut self) {
        let active = std::mem::take(&mut self.active);
        for call in active {
            self.kill_and_reap(call);
        }
    }
}

impl<C: ManagedChild> Drop for CallSupervisor<C> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `aux/listen`: start a detached loop per service directory and return.
pub fn cmd_listen(args: &[String], stderr: &mut dyn Write) -> i32 {
    if let Some((mode, rest)) = hidden(args) {
        return target::hidden("listen", mode, rest, stderr);
    }
    let opts = match ListenOpts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "{e}");
            return 2;
        }
    };
    if !opts.quiet {
        log(stderr, &format!("started on {}", opts.protodir));
    }
    for (dir, trusted) in [(&opts.servdir, false), (&opts.trustdir, true)] {
        let Some(dir) = dir else { continue };
        let mut mode = vec![
            DIR.to_string(),
            opts.protodir.clone(),
            dir.clone(),
            flag(trusted).into(),
            flag(opts.quiet).into(),
            flag(opts.immutable).into(),
        ];
        mode.extend(opts.namespace.clone());
        if let Err(e) = target::detach("listen", &mode) {
            let _ = writeln!(stderr, "listen: {}: fork: {e}", opts.proto);
            return 1;
        }
    }
    0
}

/// `listen1`: announce `address` and run `cmd` for every call, in the
/// foreground, until the announcement fails.
pub fn cmd_listen1(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if let Some((mode, rest)) = hidden(args) {
        return target::hidden("listen1", mode, rest, stderr);
    }
    let opts = match Listen1Opts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "{e}");
            return 2;
        }
    };
    target::listen1(&opts, stdout, stderr)
}

/// The donor's `syslog(…, "listen", …)`: r9 has no log daemon, so the
/// line goes to standard error.
fn log(stderr: &mut dyn Write, line: &str) {
    let _ = writeln!(stderr, "listen: {line}");
}

/// The per-call program's argument vector: `listen1`'s command as given,
/// or `aux/listen`'s `prog serv proto dir`.
pub fn call_args(ndir: &str, bin_retry: bool, prog: &str, rest: &[String]) -> Vec<String> {
    let mut v = vec![CALL.to_string(), ndir.to_string(), flag(bin_retry).into(), prog.to_string()];
    v.extend(rest.iter().cloned());
    v
}

/// What `exec` is tried with: the program, then `/bin/<prog>` for a
/// relative name when `bin_retry` (listen1.c:117-119).
pub fn exec_candidates(prog: &str, bin_retry: bool) -> Vec<String> {
    let mut v = vec![prog.to_string()];
    if bin_retry && !prog.starts_with('/') {
        v.push(format!("/bin/{prog}"));
    }
    v
}

#[cfg(target_os = "r9")]
mod target {
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::r9::process::CommandExt;
    use std::os::r9::{MountFlags, bind};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use init::newns::{LiveNamespace, NamespaceOps, NsFlags};

    use super::*;

    impl ManagedChild for Child {
        fn reap_if_exited(&mut self) -> bool {
            match self.try_wait() {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(_) => {
                    let _ = self.wait();
                    true
                }
            }
        }

        fn kill(&mut self) {
            let _ = Child::kill(self);
        }

        fn reap(&mut self) {
            let _ = Child::wait(self);
        }
    }

    /// This image again, named so it dispatches to `tool`.
    fn self_command(tool: &str) -> io::Result<Command> {
        let program = r9_9p::post::self_program()?;
        let mut command = Command::new(&program);
        command.args(r9_9p::post::leading(&program, tool, crate::canonical));
        Ok(command)
    }

    /// A detached copy of this image in one of its hidden modes, under
    /// spawn's `RFNAMEG|RFENVG|RFNOTEG`.
    pub fn detach(tool: &str, mode: &[String]) -> io::Result<Child> {
        self_command(tool)?.args(mode).spawn()
    }

    /// Parent-side supervision thread: reaps finished children and kills/reaps
    /// any rexec child whose handshake watchdog expired.
    struct Watchdog {
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Watchdog {
        fn start(calls: Arc<Mutex<CallSupervisor<Child>>>) -> Watchdog {
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                while !thread_stop.load(AtomicOrdering::Acquire) {
                    let now = Instant::now();
                    if let Ok(mut calls) = calls.lock() {
                        let _ = calls.watchdog_tick(now);
                    }
                    std::thread::sleep(WATCHDOG_TICK);
                }
            });
            Watchdog { stop, handle: Some(handle) }
        }
    }

    impl Drop for Watchdog {
        fn drop(&mut self) {
            self.stop.store(true, AtomicOrdering::Release);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    /// The supervised per-call state of one `listen1` or `dolisten` loop.
    struct ListenerCalls {
        calls: Arc<Mutex<CallSupervisor<Child>>>,
        _watchdog: Watchdog,
        markers: Option<HandshakeMarkers>,
        stderr_value: Option<String>,
        handshake_timeout: Duration,
    }

    impl ListenerCalls {
        fn new(label: &str) -> Self {
            let calls = Arc::new(Mutex::new(CallSupervisor::with_backpressure(
                MAX_CALL_CHILDREN,
                BACKPRESSURE_WAIT,
            )));
            let watchdog = Watchdog::start(Arc::clone(&calls));
            let markers = HandshakeMarkers::new(label);
            let stderr_value = std::env::var(CALL_STDERR_ENV).ok();
            let handshake_timeout =
                handshake_timeout_from_env().unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT);
            Self {
                calls,
                _watchdog: watchdog,
                markers,
                stderr_value,
                handshake_timeout,
            }
        }

        fn wait_for_slot(&self) {
            loop {
                let capacity = match self.calls.lock() {
                    Ok(mut calls) => calls.capacity(Instant::now()),
                    Err(_) => return,
                };
                match capacity {
                    Capacity::Ready => return,
                    Capacity::Backpressure(wait) => std::thread::sleep(wait),
                }
            }
        }

        fn next_marker(&mut self) -> Option<String> {
            self.markers.as_mut().and_then(HandshakeMarkers::next_marker)
        }

        fn policy(&self, prog: &str, service: Option<(&str, &str)>) -> CallPolicy {
            let value = self.stderr_value.as_deref();
            let mut policy = match service {
                Some((proto, serv)) => CallPolicy::for_service(proto, serv, prog, value),
                None => CallPolicy::for_listen1(prog, value),
            };
            policy.handshake_timeout = self.handshake_timeout;
            policy
        }

        fn spawn_call<F>(
            &self,
            now: Instant,
            policy: &CallPolicy,
            marker: Option<&str>,
            spawn: F,
        ) -> SpawnResult
        where
            F: FnOnce() -> io::Result<Child>,
        {
            let marker = marker.map(PathBuf::from);
            match self.calls.lock() {
                Ok(mut calls) => calls.spawn_guarded(now, policy, marker, spawn),
                Err(_) => SpawnResult::Failed(io::Error::other("call supervisor unavailable")),
            }
        }
    }

    /// `newns`'s commands fail one by one without ending it (libauth
    /// newns.c ORs their results): only the namespace file itself must
    /// be there.
    struct Lenient(LiveNamespace);

    impl NamespaceOps for Lenient {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.0.new_namespace()
        }
        fn clear_namespace(&mut self) -> Result<(), String> {
            self.0.clear_namespace()
        }
        fn bind(&mut self, s: &str, t: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.bind(s, t, f);
            Ok(())
        }
        fn mount(&mut self, s: &str, t: &str, a: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.mount(s, t, a, f);
            Ok(())
        }
        fn unmount(&mut self, s: Option<&str>, t: &str) -> Result<(), String> {
            let _ = self.0.unmount(s, t);
            Ok(())
        }
        fn chdir(&mut self, p: &str) -> Result<(), String> {
            let _ = self.0.chdir(p);
            Ok(())
        }
        fn import(&mut self, s: &str, tr: &str, t: &str, f: NsFlags) -> Result<(), String> {
            let _ = self.0.import(s, tr, t, f);
            Ok(())
        }
        fn read_file(&mut self, p: &str) -> Result<Vec<u8>, String> {
            self.0.read_file(p)
        }
        fn env(&mut self, n: &str) -> Option<String> {
            self.0.env(n)
        }
        fn set_env(&mut self, n: &str, v: &str) -> Result<(), String> {
            self.0.set_env(n, v)
        }
    }

    /// `becomenone`: `none` written to `#c/user`, then `newns("none",
    /// namespace)`.
    fn becomenone(namespace: Option<&str>) -> Result<(), String> {
        std::fs::OpenOptions::new()
            .write(true)
            .open("#c/user")
            .and_then(|mut f| f.write_all(b"none"))
            .map_err(|e| format!("can't become none: {e}"))?;
        init::newns::load(&mut Lenient(LiveNamespace), "none", namespace)
            .map(drop)
            .map_err(|e| format!("can't build namespace: {e}"))
    }

    /// Spawn the per-call program on `data`. For rexec calls fd 2 is opened
    /// fresh from the restricted sink/log before the child runs, so it is
    /// never a clone of the network call; stdout stays on the call.
    #[allow(clippy::too_many_arguments)]
    fn newcall(
        tool: &str,
        data: File,
        ndir: &str,
        net_env: bool,
        bin_retry: bool,
        prog: &str,
        rest: &[String],
        policy: &CallPolicy,
        marker: Option<&str>,
    ) -> io::Result<Child> {
        if policy.rexec && marker.is_none() {
            return Err(io::Error::other("rexec handshake marker unavailable"));
        }
        let out = data.try_clone()?;
        let err = if policy.rexec { None } else { Some(data.try_clone()?) };
        let mut command = self_command(tool)?;
        command
            .args(call_args(ndir, bin_retry, prog, rest))
            .stdin(Stdio::from(data))
            .stdout(Stdio::from(out));
        match err {
            Some(err) => {
                command.stderr(Stdio::from(err));
            }
            None => {
                command.stderr(call_stderr_stdio(&policy.stderr)?);
            }
        }
        if policy.rexec {
            command.env(
                HANDSHAKE_TIMEOUT_ENV,
                policy.handshake_timeout.as_millis().to_string(),
            );
            if let Some(marker) = marker {
                command.env(HANDSHAKE_MARKER_ENV, marker);
            }
        }
        if net_env {
            command.env("net", ndir);
        }
        command.spawn()
    }

    pub fn listen1(opts: &Listen1Opts, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
        let mut sink = io::sink();
        let out: &mut dyn Write = if opts.verbose { stdout } else { &mut sink };
        if !opts.trusted
            && let Err(e) = becomenone(None)
        {
            let _ = writeln!(stderr, "listen1: {e}");
            return 1;
        }
        let _ = writeln!(out, "listen started");
        let ann = match announce(&opts.address) {
            Ok(a) => a,
            Err(e) => {
                let _ = writeln!(stderr, "listen1: announce {}: {e}", opts.address);
                return 1;
            }
        };
        let (prog, rest) = opts.command.split_first().expect("parse keeps a command");
        let mut calls = ListenerCalls::new("listen1");
        let policy = calls.policy(prog.as_str(), None);
        loop {
            // Backpressure before taking another call: reap finished children
            // and sleep in bounded slices until a slot is free.
            calls.wait_for_slot();
            let (mut nctl, ndir) = match listen(&ann.dir) {
                Ok(l) => l,
                Err(e) => {
                    let _ = writeln!(stderr, "listen1: listen {}: {e}", opts.address);
                    return 1;
                }
            };
            let data = match accept(&mut nctl, &ndir) {
                Ok(d) => d,
                Err(e) => {
                    let _ =
                        writeln!(stderr, "accept {}: can't open  {ndir}/data: {e}", opts.address);
                    continue;
                }
            };
            let _ = writeln!(
                out,
                "incoming call for {} from {} in {ndir}",
                opts.address,
                remote_host(&ndir)
            );
            let _ = verb(&mut nctl, "keepalive");
            let marker = if policy.rexec { calls.next_marker() } else { None };
            let result = calls.spawn_call(Instant::now(), &policy, marker.as_deref(), || {
                newcall(
                    "listen1",
                    data,
                    &ndir,
                    true,
                    true,
                    prog.as_str(),
                    rest,
                    &policy,
                    marker.as_deref(),
                )
            });
            match result {
                SpawnResult::Spawned(_) => {}
                SpawnResult::AtCapacity => reject(&mut nctl, &ndir, "host overloaded"),
                SpawnResult::Failed(e) => {
                    let _ = writeln!(stderr, "listen1: call refused: {e}");
                    reject(&mut nctl, &ndir, "host overloaded");
                }
            }
        }
    }

    pub fn hidden(tool: &str, mode: &str, rest: &[String], stderr: &mut dyn Write) -> i32 {
        match (mode, rest) {
            (CALL, [ndir, retry, prog, args @ ..]) => call(ndir, retry == "1", prog, args, stderr),
            (DIR, [protodir, srvdir, trusted, quiet, immutable, ns @ ..]) => listendir(
                protodir,
                srvdir,
                trusted == "1",
                quiet == "1",
                immutable == "1",
                ns.first().map(String::as_str),
                stderr,
            ),
            (SERVE, [protodir, srvdir, dialstr, quiet]) => {
                serve(protodir, srvdir, dialstr, quiet == "1", stderr)
            }
            _ => {
                let _ = writeln!(stderr, "{tool}: bad {mode} arguments");
                2
            }
        }
    }

    /// The per-call child: the data file over `/dev/cons`, then the exec.
    fn call(
        ndir: &str,
        bin_retry: bool,
        prog: &str,
        args: &[String],
        stderr: &mut dyn Write,
    ) -> i32 {
        let _ = bind(Path::new(&format!("{ndir}/data")), Path::new("/dev/cons"), MountFlags::MREPL);
        let mut last = None;
        for candidate in exec_candidates(prog, bin_retry) {
            last = Some(Command::new(&candidate).args(args).exec());
        }
        let why = last.map(|e| e.to_string()).unwrap_or_default();
        let _ = writeln!(stderr, "listen: exec {prog}: {why}");
        1
    }

    /// `listendir`: the detached loop over one service directory.
    fn listendir(
        protodir: &str,
        srvdir: &str,
        trusted: bool,
        quiet: bool,
        immutable: bool,
        namespace: Option<&str>,
        stderr: &mut dyn Write,
    ) -> i32 {
        let proto = protodir.rsplit('/').next().unwrap_or(protodir).to_string();
        if !trusted && let Err(e) = becomenone(namespace) {
            log(stderr, &format!("{proto}: {e}"));
            return 1;
        }
        let mut announcements: Vec<(String, Option<Child>)> = Vec::new();
        let scan = |announcements: &mut Vec<(String, Option<Child>)>| {
            for verdict in scan_entries(&proto, protodir, &service_entries(srvdir)) {
                match verdict {
                    Scan::Add(a) => {
                        if !announcements.iter().any(|(x, _)| *x == a) {
                            announcements.push((a, None));
                        }
                    }
                    Scan::Del(a) => {
                        if let Some(i) = announcements.iter().position(|(x, _)| *x == a) {
                            let (_, child) = announcements.remove(i);
                            if let Some(mut child) = child {
                                let _ = child.kill();
                            }
                        }
                    }
                }
            }
        };
        scan(&mut announcements);
        let pid = std::process::id();
        loop {
            for (a, child) in announcements.iter_mut().filter(|(_, c)| c.is_none()) {
                std::thread::sleep(Duration::from_millis(u64::from((pid * 10) % 200)));
                let mode = [
                    SERVE.to_string(),
                    protodir.into(),
                    srvdir.into(),
                    a.clone(),
                    flag(quiet).into(),
                ];
                match detach("listen", &mode) {
                    Ok(c) => *child = Some(c),
                    Err(e) => log(stderr, &format!("couldn't fork for {a}: {e}")),
                }
            }
            // The donor waits under a 60-second alarm (or, fixed, for one
            // death); here the children are polled.
            let start = Instant::now();
            loop {
                let mut died = false;
                for (_, child) in announcements.iter_mut() {
                    if let Some(c) = child
                        && matches!(c.try_wait(), Ok(Some(_)) | Err(_))
                    {
                        *child = None;
                        died = true;
                    }
                }
                if (immutable && died) || (!immutable && start.elapsed() >= Duration::from_secs(60))
                {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            if !immutable {
                scan(&mut announcements);
            }
            if let Some(left) = Duration::from_secs(60).checked_sub(start.elapsed()) {
                std::thread::sleep(left);
            }
        }
    }

    /// One announcement's loop: announce, take calls, announce again when
    /// the listen fails.  An address in use ends it (`addr-in-use`), as
    /// any other announce failure does (`ctl`).
    fn serve(
        protodir: &str,
        srvdir: &str,
        dialstr: &str,
        quiet: bool,
        stderr: &mut dyn Write,
    ) -> i32 {
        let proto = protodir.rsplit('/').next().unwrap_or(protodir).to_string();
        loop {
            let ann = match announce(dialstr) {
                Ok(a) => a,
                Err(e) => {
                    log(stderr, &format!("giving up on {dialstr}: {e}"));
                    let why: &[u8] = if e.to_string().contains("address in use") {
                        b"addr-in-use"
                    } else {
                        b"ctl"
                    };
                    std::os::r9::exit(why);
                }
            };
            dolisten(&proto, &ann, srvdir, quiet, stderr);
        }
    }

    fn dolisten(proto: &str, ann: &Announced, srvdir: &str, quiet: bool, stderr: &mut dyn Write) {
        let mut calls = ListenerCalls::new("serve");
        loop {
            // Backpressure before taking/accepting another call.
            calls.wait_for_slot();
            let (mut nctl, ndir) = match listen(&ann.dir) {
                Ok(l) => l,
                Err(e) => {
                    if !quiet {
                        log(stderr, &format!("listen: {e}"));
                    }
                    return;
                }
            };
            let (prog, serv) = findserv(proto, &ndir, srvdir);
            let Some(prog) = prog else {
                if !quiet {
                    log(
                        stderr,
                        &format!("{proto}: unknown service '{serv}' from '{}'", remote_host(&ndir)),
                    );
                }
                reject(&mut nctl, &ndir, "connection refused");
                continue;
            };
            let data = match accept(&mut nctl, &ndir) {
                Ok(d) => d,
                Err(e) => {
                    log(stderr, &format!("can't open {ndir}/data: {e}"));
                    continue;
                }
            };
            let _ = verb(&mut nctl, "keepalive");
            if !quiet {
                log(
                    stderr,
                    &format!("{proto} call for {serv} on chan {ndir} ({})", remote_host(&ndir)),
                );
            }
            let rest = [serv.clone(), proto.to_string(), ndir.clone()];
            let policy = calls.policy(&prog, Some((proto, &serv)));
            let marker = if policy.rexec { calls.next_marker() } else { None };
            let result = calls.spawn_call(Instant::now(), &policy, marker.as_deref(), || {
                newcall(
                    "listen",
                    data,
                    &ndir,
                    false,
                    false,
                    &prog,
                    &rest,
                    &policy,
                    marker.as_deref(),
                )
            });
            match result {
                SpawnResult::Spawned(_) => {}
                SpawnResult::AtCapacity => reject(&mut nctl, &ndir, "host overloaded"),
                SpawnResult::Failed(e) => {
                    if !quiet {
                        log(stderr, &format!("{proto}: call refused: {e}"));
                    }
                    reject(&mut nctl, &ndir, "host overloaded");
                }
            }
        }
    }
}

#[cfg(not(target_os = "r9"))]
mod target {
    use std::io::Write;

    use super::Listen1Opts;

    const NO_NET: &str = "needs r9's /net and its fork";

    pub fn detach(_tool: &str, _mode: &[String]) -> std::io::Result<()> {
        Err(std::io::Error::other(NO_NET))
    }

    pub fn listen1(_opts: &Listen1Opts, _stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
        let _ = writeln!(stderr, "listen1: {NO_NET}");
        1
    }

    pub fn hidden(tool: &str, _mode: &str, _rest: &[String], stderr: &mut dyn Write) -> i32 {
        let _ = writeln!(stderr, "{tool}: {NO_NET}");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn dial_strings_split_at_the_network_directory() {
        assert_eq!(split_netdir("tcp!*!567").unwrap(), ("/net".into(), "tcp!*!567".into()));
        assert_eq!(
            split_netdir("/net.alt/tcp!*!7").unwrap(),
            ("/net.alt".into(), "tcp!*!7".into())
        );
        assert!(split_netdir("tcp").is_err());
        assert!(split_netdir("/tcp!*!7").is_err());
    }

    #[test]
    fn identity_translation_names_the_clone() {
        assert_eq!(ident_trans("/net", "tcp!*!7777"), ("/net/tcp/clone".into(), "*!7777".into()));
    }

    #[test]
    fn cs_answers_are_rerooted_at_the_netdir() {
        assert_eq!(
            cs_trans("/net.alt", "/net/tcp/clone *!564\n"),
            Some(("/net.alt/tcp/clone".into(), "*!564".into()))
        );
        assert_eq!(cs_trans("/net", "tcp!*!564"), None);
    }

    #[test]
    fn siblings_share_the_protocol_directory() {
        assert_eq!(sibling("/net/tcp/clone", "3\n"), "/net/tcp/3");
        assert_eq!(sibling("/net/tcp/3", "4"), "/net/tcp/4");
    }

    #[test]
    fn the_service_is_proto_and_local_port() {
        assert_eq!(service_name("tcp", "127.0.0.1!9901\n").as_deref(), Some("tcp9901"));
        assert_eq!(service_name("tcp", "127.0.0.1").as_deref(), Some("tcplogin"));
        assert_eq!(service_name("tcp", "1.2.3.4!../../bin/rc"), None);
        assert_eq!(service_name("tcp", "1.2.3.4!.hidden"), None);
        assert_eq!(service_name("tcp", &format!("h!{}", "9".repeat(61))), None);
    }

    #[test]
    fn scandir_announces_nonempty_proto_files() {
        let e = |name: &str, dir: bool, len: u64| Entry { name: name.into(), dir, len };
        let got = scan_entries(
            "tcp",
            "tcp",
            &[
                e("tcp9901", false, 10),
                e("tcp17010", false, 0),
                e("il566", false, 3),
                e("tcpdir", true, 0),
            ],
        );
        assert_eq!(got, vec![Scan::Add("tcp!*!9901".into()), Scan::Del("tcp!*!17010".into())]);
        assert_eq!(
            scan_entries("tcp", "/net.alt/tcp", &[e("tcp7", false, 1)]),
            vec![Scan::Add("/net.alt/tcp!*!7".into())]
        );
    }

    #[test]
    fn listen_defaults_to_bin_service_and_tcp() {
        let o = ListenOpts::parse(&[]).unwrap();
        assert_eq!(o.servdir.as_deref(), Some("/bin/service"));
        assert_eq!(o.trustdir, None);
        assert_eq!((o.protodir.as_str(), o.proto.as_str()), ("tcp", "tcp"));
    }

    #[test]
    fn listen_t_alone_has_no_untrusted_dir() {
        let o = ListenOpts::parse(&s(&["-q", "-t", "/boot", "tcp"])).unwrap();
        assert_eq!(o.servdir, None);
        assert_eq!(o.trustdir.as_deref(), Some("/boot"));
        assert!(o.quiet && !o.immutable);
        let o = ListenOpts::parse(&s(&["-i", "-d", "/s", "-t", "/t", "/net.alt/il"])).unwrap();
        assert_eq!((o.servdir.as_deref(), o.trustdir.as_deref()), (Some("/s"), Some("/t")));
        assert_eq!((o.protodir.as_str(), o.proto.as_str()), ("/net.alt/il", "il"));
        assert!(o.immutable);
        assert!(ListenOpts::parse(&s(&["tcp", "il"])).is_err());
    }

    #[test]
    fn listen1_takes_the_address_then_the_command() {
        let o = Listen1Opts::parse(&s(&["-t", "tcp!*!567", "/amd64/bin/authsrv", "-d"])).unwrap();
        assert!(o.trusted && !o.verbose);
        assert_eq!(o.address, "tcp!*!567");
        assert_eq!(o.command, s(&["/amd64/bin/authsrv", "-d"]));
        assert!(Listen1Opts::parse(&s(&["tcp!*!7777"])).is_err());
        assert!(Listen1Opts::parse(&s(&["-x", "tcp!*!7", "echo"])).is_err());
        let o = Listen1Opts::parse(&s(&["-tv", "tcp!*!7", "echo", "hi"])).unwrap();
        assert!(o.trusted && o.verbose);
    }

    #[test]
    fn the_call_mode_carries_the_command() {
        assert_eq!(
            call_args("/net/tcp/4", true, "echo", &s(&["hi"])),
            s(&[CALL, "/net/tcp/4", "1", "echo", "hi"])
        );
        assert_eq!(hidden(&s(&[CALL, "x"])).map(|(m, r)| (m, r.len())), Some((CALL, 1)));
        assert_eq!(hidden(&s(&["-t", "x"])), None);
        assert_eq!(exec_candidates("echo", true), s(&["echo", "/bin/echo"]));
        assert_eq!(exec_candidates("echo", false), s(&["echo"]));
        assert_eq!(exec_candidates("/bin/echo", true), s(&["/bin/echo"]));
    }

    /// The file protocol of announce/listen/accept against a tree of plain
    /// files standing in for `/net`.
    #[test]
    fn announce_listen_accept_walk_the_conversation_files() {
        let root = std::env::temp_dir().join(format!("listen-net-{}", std::process::id()));
        let tcp = root.join("tcp");
        std::fs::create_dir_all(tcp.join("3")).unwrap();
        std::fs::create_dir_all(tcp.join("4")).unwrap();
        std::fs::write(tcp.join("clone"), "3").unwrap();
        std::fs::write(tcp.join("3/listen"), "4").unwrap();
        std::fs::write(tcp.join("4/data"), "").unwrap();
        std::fs::write(tcp.join("4/local"), "127.0.0.1!9901\n").unwrap();
        std::fs::write(tcp.join("4/remote"), "10.0.0.7!40000\n").unwrap();
        let netdir = root.to_string_lossy().into_owned();

        let ann = announce(&format!("{netdir}/tcp!*!9901")).unwrap();
        assert_eq!(ann.dir, format!("{netdir}/tcp/3"));
        assert_eq!(std::fs::read_to_string(tcp.join("clone")).unwrap(), "3announce *!9901");

        let (mut nctl, ndir) = listen(&ann.dir).unwrap();
        assert_eq!(ndir, format!("{netdir}/tcp/4"));
        let _data = accept(&mut nctl, &ndir).unwrap();
        assert_eq!(std::fs::read_to_string(tcp.join("3/listen")).unwrap(), "4accept 4");
        assert_eq!(remote_host(&ndir), "10.0.0.7");

        let srv = root.join("service");
        std::fs::create_dir_all(&srv).unwrap();
        let srvdir = srv.to_string_lossy().into_owned();
        assert_eq!(findserv("tcp", &ndir, &srvdir), (None, "tcp9901".into()));
        std::fs::write(srv.join("tcp9901"), "").unwrap();
        assert_eq!(findserv("tcp", &ndir, &srvdir), (None, "tcp9901".into()));
        std::fs::write(srv.join("tcp9901"), "#!/bin/rc\n").unwrap();
        assert_eq!(
            findserv("tcp", &ndir, &srvdir),
            (Some(format!("{srvdir}/tcp9901")), "tcp9901".into())
        );
        std::fs::write(srv.join("tcp17010"), "").unwrap();
        let mut scanned = scan_entries("tcp", "tcp", &service_entries(&srvdir));
        scanned.sort_by_key(|s| format!("{s:?}"));
        assert_eq!(scanned, vec![Scan::Add("tcp!*!9901".into()), Scan::Del("tcp!*!17010".into())]);
        assert!(service_entries(&format!("{srvdir}/absent")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    struct MockChild {
        state: Arc<Mutex<MockState>>,
    }

    #[derive(Default)]
    struct MockState {
        exited: bool,
        killed: bool,
        reaped: bool,
    }

    impl MockChild {
        fn new() -> (MockChild, Arc<Mutex<MockState>>) {
            let state = Arc::new(Mutex::new(MockState::default()));
            (MockChild { state: Arc::clone(&state) }, state)
        }
    }

    impl ManagedChild for MockChild {
        fn reap_if_exited(&mut self) -> bool {
            let state = self.state.lock().unwrap();
            state.exited || state.reaped
        }

        fn kill(&mut self) {
            self.state.lock().unwrap().killed = true;
        }

        fn reap(&mut self) {
            self.state.lock().unwrap().reaped = true;
        }
    }

    fn test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("listen-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn listen_caps_32_children_reaps_and_backpressures() {
        let mut sup = CallSupervisor::with_backpressure(MAX_CALL_CHILDREN, Duration::from_millis(25));
        let now = Instant::now();
        let mut states = Vec::new();
        for i in 0..MAX_CALL_CHILDREN {
            let (child, state) = MockChild::new();
            match sup.spawn(now, None, || Ok(child)) {
                SpawnResult::Spawned(id) => assert_eq!(id, i as u64 + 1),
                other => panic!("unexpected spawn result: {other:?}"),
            }
            states.push(state);
        }
        assert_eq!(sup.active(), MAX_CALL_CHILDREN);
        assert!(sup.at_cap());

        // The 33rd call is refused before spawning; the closure must not run.
        let mut called = false;
        match sup.spawn(now, None, || {
            called = true;
            let (child, _) = MockChild::new();
            Ok(child)
        }) {
            SpawnResult::AtCapacity => {}
            other => panic!("unexpected spawn result at cap: {other:?}"),
        }
        assert!(!called);
        assert_eq!(sup.active(), MAX_CALL_CHILDREN);

        // At the cap the loop is told to sleep in a bounded slice, not spin.
        match sup.capacity(now) {
            Capacity::Backpressure(wait) => {
                assert_eq!(wait, Duration::from_millis(25));
            }
            Capacity::Ready => panic!("at cap without a backpressure bound"),
        }

        // Backpressure retries with bounded sleeps; finished children are reaped.
        let mut sleeps = 0;
        let clock = std::cell::Cell::new(now);
        sup.wait_for_slot(
            || clock.get(),
            |wait| {
                assert!(wait > Duration::ZERO && wait <= Duration::from_millis(25));
                sleeps += 1;
                clock.set(clock.get() + wait);
                if sleeps == 2 {
                    states[9].lock().unwrap().exited = true;
                    states[10].lock().unwrap().exited = true;
                }
            },
        );
        assert_eq!(sleeps, 2);
        assert_eq!(sup.active(), MAX_CALL_CHILDREN - 2);
        assert_eq!(sup.reaped_total(), 2);

        // A spawn failure consumes no slot; a subsequent call can take it.
        match sup.spawn(now, None, || Err(io::Error::other("spawn refused"))) {
            SpawnResult::Failed(e) => assert!(e.to_string().contains("spawn refused")),
            other => panic!("unexpected failed spawn result: {other:?}"),
        }
        assert_eq!(sup.active(), MAX_CALL_CHILDREN - 2);
        let (child, _) = MockChild::new();
        assert!(matches!(sup.spawn(now, None, || Ok(child)), SpawnResult::Spawned(_)));
        let (child, _) = MockChild::new();
        assert!(matches!(sup.spawn(now, None, || Ok(child)), SpawnResult::Spawned(_)));
        assert_eq!(sup.active(), MAX_CALL_CHILDREN);
    }

    #[test]
    fn listen_rexec_fails_closed_without_healthy_handshake_marker() {
        let policy = CallPolicy::rexec_policy(CallStderr::Sink);
        let mut sup = CallSupervisor::with_backpressure(4, Duration::from_millis(10));
        let t0 = Instant::now();

        // No marker path: refuse before invoking spawn.
        let mut called = false;
        match sup.spawn_guarded(t0, &policy, None, || {
            called = true;
            Ok(MockChild::new().0)
        }) {
            SpawnResult::Failed(e) => assert!(e.to_string().contains("marker")),
            other => panic!("unexpected spawn result: {other:?}"),
        }
        assert!(!called);
        assert_eq!(sup.active(), 0);

        let dir = test_dir("marker-health");
        let missing_parent = dir.join("absent").join("ready");
        called = false;
        match sup.spawn_guarded(t0, &policy, Some(missing_parent), || {
            called = true;
            Ok(MockChild::new().0)
        }) {
            SpawnResult::Failed(e) => assert!(e.to_string().contains("directory")),
            other => panic!("unexpected spawn result: {other:?}"),
        }
        assert!(!called);
        assert_eq!(sup.active(), 0);

        let collision = dir.join("already");
        std::fs::write(&collision, b"1").unwrap();
        called = false;
        match sup.spawn_guarded(t0, &policy, Some(collision), || {
            called = true;
            Ok(MockChild::new().0)
        }) {
            SpawnResult::Failed(e) => assert!(e.to_string().contains("already")),
            other => panic!("unexpected spawn result: {other:?}"),
        }
        assert!(!called);
        assert_eq!(sup.active(), 0);

        let mut zero = policy.clone();
        zero.handshake_timeout = Duration::ZERO;
        let marker = dir.join("ready");
        called = false;
        match sup.spawn_guarded(t0, &zero, Some(marker.clone()), || {
            called = true;
            Ok(MockChild::new().0)
        }) {
            SpawnResult::Failed(e) => assert!(e.to_string().contains("timeout")),
            other => panic!("unexpected spawn result: {other:?}"),
        }
        assert!(!called);
        assert_eq!(sup.active(), 0);

        // A healthy marker path permits the rexec spawn; if the child never
        // marks the handshake the watchdog still kills and reaps it.
        let (child, state) = MockChild::new();
        let id = match sup.spawn_guarded(t0, &policy, Some(marker.clone()), || Ok(child)) {
            SpawnResult::Spawned(id) => id,
            other => panic!("unexpected spawn result: {other:?}"),
        };
        assert_eq!(sup.handshaking(), 1);
        assert_eq!(sup.enforce_watchdog(t0 + policy.handshake_timeout), vec![id]);
        {
            let state = state.lock().unwrap();
            assert!(state.killed && state.reaped);
        }

        // If the marker directory disappears after spawn, marker creation
        // fails and the watchdog remains armed (bounded, never fail-open).
        let gone_dir = dir.join("gone");
        std::fs::create_dir_all(&gone_dir).unwrap();
        let gone_marker = gone_dir.join("ready");
        let (child2, state2) = MockChild::new();
        let id2 = match sup.spawn_guarded(t0, &policy, Some(gone_marker.clone()), || Ok(child2))
        {
            SpawnResult::Spawned(id) => id,
            other => panic!("unexpected spawn result: {other:?}"),
        };
        std::fs::remove_dir_all(&gone_dir).unwrap();
        assert!(!mark_handshake_complete_at(&gone_marker.to_string_lossy()));
        assert_eq!(sup.enforce_watchdog(t0 + policy.handshake_timeout), vec![id2]);
        {
            let state2 = state2.lock().unwrap();
            assert!(state2.killed && state2.reaped);
        }

        // Non-rexec services still spawn without marker provisioning.
        let non_rexec = CallPolicy::for_listen1("/bin/authsrv", None);
        let (child3, _) = MockChild::new();
        assert!(matches!(
            sup.spawn_guarded(t0, &non_rexec, None, || Ok(child3)),
            SpawnResult::Spawned(_)
        ));

        // The marker directory health check fails closed after removal and
        // refuses reuse of an existing path.
        let mut markers = HandshakeMarkers::new("health").unwrap();
        let path = markers.next_marker().unwrap();
        let marker_dir = PathBuf::from(&path).parent().unwrap().to_path_buf();
        assert!(markers.is_healthy());
        assert!(marker_dir.is_dir());
        let _ = std::fs::remove_dir_all(&marker_dir);
        assert!(!markers.is_healthy());
        assert!(markers.next_marker().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listen_call_watchdog_closes_blocked_handshake() {
        let mut sup = CallSupervisor::with_backpressure(4, Duration::from_millis(10));
        let t0 = Instant::now();

        // A child blocked in its handshake is killed and reaped at the deadline.
        let (blocked, state) = MockChild::new();
        let id = match sup.spawn(
            t0,
            Some(HandshakeWatch { timeout: Duration::from_millis(100), marker: None }),
            || Ok(blocked),
        ) {
            SpawnResult::Spawned(id) => id,
            other => panic!("unexpected spawn result: {other:?}"),
        };
        assert!(sup.enforce_watchdog(t0 + Duration::from_millis(50)).is_empty());
        assert!(!state.lock().unwrap().killed);
        assert_eq!(sup.active(), 1);
        assert_eq!(sup.handshaking(), 1);
        assert_eq!(sup.enforce_watchdog(t0 + Duration::from_millis(100)), vec![id]);
        {
            let state = state.lock().unwrap();
            assert!(state.killed && state.reaped);
        }
        assert_eq!(sup.active(), 0);
        assert_eq!(sup.timed_out_total(), 1);
        assert_eq!(sup.reaped_total(), 1);

        // Completing the handshake disarms the watchdog.
        let (serving, serving_state) = MockChild::new();
        let id2 = match sup.spawn(
            t0,
            Some(HandshakeWatch { timeout: Duration::from_millis(100), marker: None }),
            || Ok(serving),
        ) {
            SpawnResult::Spawned(id) => id,
            other => panic!("unexpected spawn result: {other:?}"),
        };
        assert!(sup.handshake_complete(id2));
        assert!(!sup.handshake_complete(id2 + 99));
        assert!(sup.watchdog_tick(t0 + Duration::from_secs(10)).is_empty());
        {
            let serving_state = serving_state.lock().unwrap();
            assert!(!serving_state.killed && !serving_state.reaped);
        }
        assert_eq!(sup.handshaking(), 0);
        assert_eq!(sup.active(), 1);

        // A marker created after a successful handshake also disarms it.
        let dir = test_dir("watchdog");
        let marker = dir.join("ready");
        let (marked, marked_state) = MockChild::new();
        match sup.spawn(
            t0,
            Some(HandshakeWatch {
                timeout: Duration::from_millis(100),
                marker: Some(marker.clone()),
            }),
            || Ok(marked),
        ) {
            SpawnResult::Spawned(_) => {}
            other => panic!("unexpected spawn result: {other:?}"),
        }
        std::fs::write(&marker, b"1").unwrap();
        assert!(sup.watchdog_tick(t0 + Duration::from_secs(1)).is_empty());
        assert!(!marker.exists());
        assert!(sup.watchdog_tick(t0 + Duration::from_secs(100)).is_empty());
        {
            let marked_state = marked_state.lock().unwrap();
            assert!(!marked_state.killed && !marked_state.reaped);
        }

        // Normal exit is reaped without a kill.
        let (exited, exited_state) = MockChild::new();
        match sup.spawn(t0, None, || Ok(exited)) {
            SpawnResult::Spawned(_) => {}
            other => panic!("unexpected spawn result: {other:?}"),
        }
        exited_state.lock().unwrap().exited = true;
        assert_eq!(sup.reap(t0), 1);
        assert!(!exited_state.lock().unwrap().killed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listen_redirects_child_fd2_to_restricted_sink() {
        assert!(is_rexec_program("/bin/rexexec"));
        assert!(is_rexec_program("hrexexec"));
        assert!(!is_rexec_program("/bin/authsrv"));
        assert!(is_rexec_service("tcp", "tcp17009"));
        assert!(!is_rexec_service("tcp", "tcp17010"));
        assert_eq!(call_stderr_from_value(None), CallStderr::Sink);
        assert_eq!(call_stderr_from_value(Some("")), CallStderr::Sink);
        assert_eq!(call_stderr_from_value(Some(STDERR_SINK)), CallStderr::Sink);
        assert_eq!(
            call_stderr_from_value(Some("/tmp/rexec.log")),
            CallStderr::Log("/tmp/rexec.log".into())
        );
        assert_eq!(
            handshake_timeout_from_value(Some("60000")),
            Some(Duration::from_secs(60))
        );
        assert_eq!(handshake_timeout_from_value(Some("0")), None);
        assert_eq!(handshake_timeout_from_value(Some("not-a-number")), None);

        let p = CallPolicy::for_listen1("/bin/rexexec", None);
        assert!(p.rexec && p.stderr == CallStderr::Sink);
        let p = CallPolicy::for_service("tcp", "tcp17009", "/bin/service/tcp17009", Some("/tmp/x"));
        assert!(p.rexec && p.stderr == CallStderr::Log("/tmp/x".into()));
        let p = CallPolicy::for_service("tcp", "tcp17010", "/bin/service/tcp17010", Some("/tmp/x"));
        assert!(!p.rexec);
        let p = CallPolicy::for_listen1("/bin/authsrv", Some("/tmp/x"));
        assert!(!p.rexec && p.stderr == CallStderr::Sink);

        let dir = test_dir("fd2");
        let data_path = dir.join("data");
        let data = OpenOptions::new().read(true).write(true).create(true).open(&data_path).unwrap();
        let out = data.try_clone().unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("printf stdout; printf secret >&2")
            .stdin(Stdio::from(data.try_clone().unwrap()))
            .stdout(Stdio::from(out))
            .stderr(call_stderr_stdio(&CallStderr::Sink).unwrap())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&data_path).unwrap(), "stdout");

        // A restricted append-only log captures fd2; stdout stays on the call.
        let log_path = dir.join("rexec.stderr.log");
        let log = CallStderr::Log(log_path.to_string_lossy().into_owned());
        let data2_path = dir.join("data2");
        let data2 = OpenOptions::new().read(true).write(true).create(true).open(&data2_path).unwrap();
        let out2 = data2.try_clone().unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("printf out2; printf secret2 >&2")
            .stdin(Stdio::from(data2.try_clone().unwrap()))
            .stdout(Stdio::from(out2))
            .stderr(call_stderr_stdio(&log).unwrap())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&data2_path).unwrap(), "out2");
        assert_eq!(std::fs::read_to_string(&log_path).unwrap(), "secret2");
        #[cfg(all(unix, not(target_os = "r9")))]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Append, never truncate.
        let data3_path = dir.join("data3");
        let data3 = OpenOptions::new().read(true).write(true).create(true).open(&data3_path).unwrap();
        let out3 = data3.try_clone().unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("printf out3; printf more >&2")
            .stdin(Stdio::from(data3.try_clone().unwrap()))
            .stdout(Stdio::from(out3))
            .stderr(call_stderr_stdio(&log).unwrap())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&data3_path).unwrap(), "out3");
        assert_eq!(std::fs::read_to_string(&log_path).unwrap(), "secret2more");

        // The marker helper writes the disarm signal.
        let marker = dir.join("ready");
        assert!(mark_handshake_complete_at(&marker.to_string_lossy()));
        assert!(marker.exists());
        assert!(!mark_handshake_complete_at(""));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
