//! Native minimega `cc` agent (RON handshake + Go-gob messages).
//!
//! The private `MMCC`/NDJSON daemon in [`crate`] remains untouched; this
//! module implements the pinned miniccc behavior over a byte stream so host
//! tests can drive it with mock streams and executors, and `r9-cc` can run
//! it over `/dev/virtio-ports/cc`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::fs_stage;
use crate::ron::{
    Client, Command, ConnTest, File as RonFile, MESSAGE_CLIENT, MESSAGE_COMMAND, MESSAGE_FILE,
    MESSAGE_HEARTBEAT, Message, PART_SIZE, Process, RON_VERSION, Response, major_version,
};
use crate::ron_gob::{GobDecoder, GobEncoder, GobError, exchange_ron_magic};
use crate::sha256::Sha256;

/// Maximum captured bytes of stdout (and of stderr) per command.
pub const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// Default periodic heartbeat interval.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// Default time to wait for the next file chunk.
pub const FILE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Bound on queued `MESSAGE_FILE` messages waiting for a command receiver.
pub const FILE_QUEUE_LIMIT: usize = 1024;
/// Default process polling interval.
pub const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Native agent advertised version string.
pub const AGENT_VERSION: &str = "r9-cc-0.1.0";
/// Native agent OS string.
pub const AGENT_OS: &str = "plan9";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Configuration for one native agent (persistent across reconnects).
#[derive(Clone, Debug)]
pub struct NativeConfig {
    pub uuid: String,
    pub arch: String,
    pub os: String,
    pub version: String,
    pub hostname: String,
    pub ips: Vec<String>,
    pub macs: Vec<String>,
    pub capabilities: Vec<String>,
    pub tags: BTreeMap<String, String>,
    pub search_path: Option<String>,
    pub heartbeat_interval: Duration,
    pub file_idle_timeout: Duration,
    pub poll_interval: Duration,
}

impl NativeConfig {
    /// Host/default metadata, including the `R9_CC_UUID` override.
    pub fn for_this_host() -> Self {
        let uuid = std::env::var("R9_CC_UUID")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .unwrap_or_default();
        Self {
            uuid,
            arch: normalize_arch(std::env::consts::ARCH),
            os: AGENT_OS.to_owned(),
            version: AGENT_VERSION.to_owned(),
            hostname: read_hostname(),
            ips: Vec::new(),
            macs: Vec::new(),
            capabilities: vec!["exec".to_owned(), "files".to_owned()],
            tags: BTreeMap::new(),
            search_path: std::env::var("PATH").ok(),
            heartbeat_interval: HEARTBEAT_INTERVAL,
            file_idle_timeout: FILE_IDLE_TIMEOUT,
            poll_interval: POLL_INTERVAL,
        }
    }
}

fn normalize_arch(raw: &str) -> String {
    match raw {
        "amd64" | "x86_64" => "x86_64".to_owned(),
        "arm64" | "aarch64" => "aarch64".to_owned(),
        other => other.to_owned(),
    }
}

fn read_hostname() -> String {
    fs::read_to_string("/dev/sysname")
        .map(|name| name.trim().to_owned())
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "r9-node".to_owned())
}

/// One prepared native command argv.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecPlan {
    /// Resolved executable path.
    pub program: PathBuf,
    /// Original argv (argv[0] is the server-supplied program name).
    pub argv: Vec<String>,
    pub background: bool,
}

/// One spawned native child process handle.
pub trait NativeChild: Send {
    fn pid(&self) -> u32;
    fn try_wait(&mut self) -> io::Result<Option<i32>>;
    fn kill(&mut self) -> io::Result<()>;
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        None
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        None
    }
}

/// Process execution seam (real `std::process` or host-test mock).
pub trait NativeExecutor: Send + Sync {
    fn spawn(&self, plan: &ExecPlan) -> io::Result<Box<dyn NativeChild>>;
}

/// Real executor used on r9 and host binaries.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessExecutor;

impl NativeExecutor for ProcessExecutor {
    fn spawn(&self, plan: &ExecPlan) -> io::Result<Box<dyn NativeChild>> {
        let mut command = ProcessCommand::new(&plan.program);
        if plan.argv.len() > 1 {
            command.args(&plan.argv[1..]);
        }
        command.stdin(Stdio::null());
        if plan.background {
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
        } else {
            command.stdout(Stdio::piped());
            command.stderr(Stdio::piped());
        }
        let child = command.spawn()?;
        Ok(Box::new(RealChild { child }))
    }
}

struct RealChild {
    child: std::process::Child,
}

impl NativeChild for RealChild {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        Ok(self.child.try_wait()?.map(|status| status.code().unwrap_or(-1)))
    }

    fn kill(&mut self) -> io::Result<()> {
        #[cfg(target_os = "r9")]
        {
            let path = format!("/proc/{}/notepg", self.child.id());
            if let Ok(mut note) = OpenOptions::new().write(true).open(path) {
                let _ = note.write_all(b"kill");
            }
        }
        self.child.kill()
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>)
    }
}

// ---------------------------------------------------------------------------
// IPv4/Unix file mode helpers
// ---------------------------------------------------------------------------

#[cfg(target_os = "r9")]
fn metadata_mode(meta: &fs::Metadata) -> u32 {
    use std::os::r9::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(all(unix, not(target_os = "r9")))]
fn metadata_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(any(target_os = "r9", unix)))]
fn metadata_mode(_meta: &fs::Metadata) -> u32 {
    0o644
}

#[cfg(target_os = "r9")]
fn set_open_mode(options: &mut OpenOptions, perm: u32) {
    use std::os::r9::fs::OpenOptionsExt;
    options.mode(perm);
}

#[cfg(all(unix, not(target_os = "r9")))]
fn set_open_mode(options: &mut OpenOptions, perm: u32) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(perm);
}

#[cfg(not(any(target_os = "r9", unix)))]
fn set_open_mode(_options: &mut OpenOptions, _perm: u32) {}

#[cfg(target_os = "r9")]
fn apply_permissions(path: &Path, perm: u32) -> io::Result<()> {
    use std::os::r9::fs::PermissionsExt;
    let permissions = fs::Permissions::from_mode(perm & 0o777);
    match fs::set_permissions(path, permissions) {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(()),
        other => other,
    }
}

#[cfg(all(unix, not(target_os = "r9")))]
fn apply_permissions(path: &Path, perm: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let permissions = fs::Permissions::from_mode(perm & 0o777);
    fs::set_permissions(path, permissions)
}

#[cfg(not(any(target_os = "r9", unix)))]
fn apply_permissions(_path: &Path, _perm: u32) -> io::Result<()> {
    Ok(())
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && metadata_mode(&meta) & 0o111 != 0,
        Err(_) => false,
    }
}

/// Resolve a program like miniccc's `lookPath`: search PATH first, then
/// `<stage_root>/files/<name>` for a bare name.
pub fn resolve_program(
    program: &str,
    stage_root: &Path,
    search_path: Option<&str>,
) -> Result<PathBuf, String> {
    if program.is_empty() || program.as_bytes().contains(&0) {
        return Err(String::from("exec: invalid program name"));
    }
    if program.contains('/') {
        let path = Path::new(program);
        if is_executable_file(path) {
            return Ok(path.to_path_buf());
        }
        return Err(format!("exec: {program}: executable file not found"));
    }
    let path_list =
        search_path.map(str::to_owned).or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
    for dir in path_list.split(':') {
        let dir = if dir.is_empty() { "." } else { dir };
        let candidate = Path::new(dir).join(program);
        if is_executable_file(&candidate) {
            return Ok(candidate);
        }
    }
    let fallback = stage_root.join("files").join(program);
    if is_executable_file(&fallback) {
        return Ok(fallback);
    }
    Err(format!("exec: {program}: executable file not found in $PATH"))
}

// ---------------------------------------------------------------------------
// Connection writer and session context
// ---------------------------------------------------------------------------

struct ConnState {
    encoder: Option<GobEncoder<Box<dyn Write + Send>>>,
    greeted: bool,
    closed: bool,
}

struct Connection {
    state: Mutex<ConnState>,
}

impl Connection {
    fn new(writer: Box<dyn Write + Send>) -> Self {
        Self {
            state: Mutex::new(ConnState {
                encoder: Some(GobEncoder::new(writer)),
                greeted: false,
                closed: false,
            }),
        }
    }

    fn send(&self, msg: &Message) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "connection closed"));
        }
        if !state.greeted && msg.msg_type != MESSAGE_CLIENT {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "handshake not sent"));
        }
        let Some(encoder) = state.encoder.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "connection closed"));
        };
        match encoder.encode_message(msg) {
            Ok(()) => {
                state.greeted = true;
                Ok(())
            }
            Err(e) => Err(io::Error::new(io::ErrorKind::Other, e.to_string())),
        }
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.encoder = None;
    }
}

struct SessionCtx {
    conn: Arc<Connection>,
    ended: AtomicBool,
    pending: Mutex<VecDeque<Command>>,
    ready: Condvar,
    resent: Mutex<BTreeMap<i64, Command>>,
    files: Mutex<VecDeque<Message>>,
    files_ready: Condvar,
    wake_tx: mpsc::Sender<()>,
    wake_rx: Mutex<mpsc::Receiver<()>>,
}

enum FileWait {
    Message(Message),
    Timeout,
    Closed,
}

impl SessionCtx {
    fn new(conn: Arc<Connection>) -> Self {
        let (wake_tx, wake_rx) = mpsc::channel();
        Self {
            conn,
            ended: AtomicBool::new(false),
            pending: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            resent: Mutex::new(BTreeMap::new()),
            files: Mutex::new(VecDeque::new()),
            files_ready: Condvar::new(),
            wake_tx,
            wake_rx: Mutex::new(wake_rx),
        }
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.conn.close();
        self.ready.notify_all();
        self.files_ready.notify_all();
        self.wake();
    }

    fn wake(&self) {
        let _ = self.wake_tx.send(());
    }

    fn push_file(&self, msg: Message) -> Result<(), String> {
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        if files.len() >= FILE_QUEUE_LIMIT {
            return Err(String::from("MESSAGE_FILE queue exceeds limit"));
        }
        files.push_back(msg);
        self.files_ready.notify_all();
        Ok(())
    }

    fn wait_file(&self, deadline: Instant) -> FileWait {
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(msg) = files.pop_front() {
                return FileWait::Message(msg);
            }
            if self.ended() {
                return FileWait::Closed;
            }
            let now = Instant::now();
            if now >= deadline {
                return FileWait::Timeout;
            }
            let wait = deadline - now;
            let (guard, _) =
                self.files_ready.wait_timeout(files, wait).unwrap_or_else(|e| e.into_inner());
            files = guard;
        }
    }

    fn take_resent_copies(&self, commands: &BTreeMap<i64, Command>) -> BTreeSet<i64> {
        let mut resent = self.resent.lock().unwrap_or_else(|e| e.into_inner());
        let mut copies = BTreeSet::new();
        for (id, cmd) in commands {
            if let Some(original) = resent.get(id) {
                if same_command(original, cmd) {
                    copies.insert(*id);
                }
            }
        }
        resent.clear();
        copies
    }
}

fn same_command(a: &Command, b: &Command) -> bool {
    let mut x = a.clone();
    let mut y = b.clone();
    x.checked_in.clear();
    y.checked_in.clear();
    x.issued = 0;
    y.issued = 0;
    x.filter = None;
    y.filter = None;
    x == y
}

struct TrackedProcess {
    pid: u32,
    command: Vec<String>,
    handle: Arc<Mutex<Box<dyn NativeChild>>>,
}

struct InnerState {
    uuid: String,
    responses: Vec<Response>,
    tags: BTreeMap<String, String>,
    last_command_id: i64,
    processes: BTreeMap<u32, TrackedProcess>,
    log_level: Option<i64>,
    current_wake: Option<mpsc::Sender<()>>,
}

struct NativeInner<E: NativeExecutor> {
    config: NativeConfig,
    stage_root: PathBuf,
    executor: Arc<E>,
    state: Mutex<InnerState>,
    previous: Mutex<Option<Arc<SessionCtx>>>,
    worker_gate: Mutex<()>,
}

impl<E: NativeExecutor> NativeInner<E> {
    fn notify_wake(&self) {
        let sender = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.current_wake.clone()
        };
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
    }

    fn append_response(&self, resp: Response) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_command_id = resp.id;
        state.responses.push(resp);
        let sender = state.current_wake.clone();
        drop(state);
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
    }
}

/// Native minimega cc agent; cloneable handle around persistent state.
pub struct NativeAgent<E: NativeExecutor> {
    inner: Arc<NativeInner<E>>,
}

impl<E: NativeExecutor> Clone for NativeAgent<E> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<E: NativeExecutor + 'static> NativeAgent<E> {
    pub fn new(stage_root: PathBuf, executor: E) -> Self {
        Self::with_config(stage_root, executor, NativeConfig::for_this_host())
    }

    pub fn with_config(stage_root: PathBuf, executor: E, config: NativeConfig) -> Self {
        let state = InnerState {
            uuid: config.uuid.clone(),
            responses: Vec::new(),
            tags: config.tags.clone(),
            last_command_id: 0,
            processes: BTreeMap::new(),
            log_level: None,
            current_wake: None,
        };
        Self {
            inner: Arc::new(NativeInner {
                config,
                stage_root,
                executor: Arc::new(executor),
                state: Mutex::new(state),
                previous: Mutex::new(None),
                worker_gate: Mutex::new(()),
            }),
        }
    }

    pub fn config(&self) -> &NativeConfig {
        &self.inner.config
    }

    pub fn uuid(&self) -> String {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.uuid.clone()
    }

    pub fn last_command_id(&self) -> i64 {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_command_id
    }

    pub fn responses(&self) -> Vec<Response> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.responses.clone()
    }

    pub fn processes(&self) -> Vec<Process> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .processes
            .values()
            .map(|entry| Process { pid: entry.pid as i64, command: entry.command.clone() })
            .collect()
    }

    pub fn add_tag(&self, key: impl Into<String>, value: impl Into<String>) {
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.tags.insert(key.into(), value.into());
        }
        self.inner.notify_wake();
    }

    /// Run one native connection: RON handshake, first client handshake
    /// message, ack, then the mux/worker/heartbeat session.  Returns
    /// `Ok(())` on clean host EOF and `Err` on malformed native input.
    pub fn run_connection<R, W>(&self, mut reader: R, mut writer: W) -> io::Result<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        exchange_ron_magic(&mut reader, &mut writer)?;
        self.run_connection_after_ron(reader, writer)
    }

    /// Run one native connection after the RON magic has been exchanged:
    /// first client handshake message, ack, then the mux/worker/heartbeat
    /// session.  Returns `Ok(())` on clean host EOF and `Err` on malformed
    /// native input.
    pub fn run_connection_after_ron<R, W>(&self, reader: R, writer: W) -> io::Result<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let conn = Arc::new(Connection::new(Box::new(writer)));
        let inner = self.inner.clone();

        if let Err(e) = send_handshake(&inner, &conn) {
            conn.close();
            return Err(e);
        }

        let mut decoder = GobDecoder::new(reader);
        let first = match decoder.decode_message() {
            Ok(msg) => msg,
            Err(e) => {
                conn.close();
                return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string()));
            }
        };
        if first.msg_type != MESSAGE_CLIENT {
            conn.close();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected MESSAGE_CLIENT handshake ack",
            ));
        }
        let Some(first_client) = first.client.as_ref() else {
            conn.close();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MESSAGE_CLIENT handshake ack without client metadata",
            ));
        };
        if major_version(&first.version) != 1 {
            conn.close();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported RON server version {:?}", first.version),
            ));
        }
        {
            let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.uuid.is_empty() {
                let adopted = if !first_client.uuid.is_empty() {
                    first_client.uuid.clone()
                } else {
                    first.uuid.clone()
                };
                if !adopted.is_empty() {
                    state.uuid = adopted;
                }
            }
        }

        let session = Arc::new(SessionCtx::new(conn.clone()));
        adopt_previous(&inner, &session);
        {
            let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.current_wake = Some(session.wake_tx.clone());
        }

        let hb_inner = inner.clone();
        let hb_session = session.clone();
        let heartbeat_handle = thread::spawn(move || heartbeat_loop(hb_inner, hb_session));

        let worker_inner = inner.clone();
        let worker_session = session.clone();
        let _worker_handle = thread::spawn(move || worker_loop(worker_inner, worker_session));

        let needs_prompt_heartbeat = {
            let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            !state.responses.is_empty()
        };
        if needs_prompt_heartbeat {
            session.wake();
        }

        let loop_result = mux_loop(&inner, &session, &mut decoder);
        session.end();
        let _ = heartbeat_handle.join();
        loop_result
    }
}

fn adopt_previous<E: NativeExecutor>(inner: &NativeInner<E>, session: &Arc<SessionCtx>) {
    let mut slot = inner.previous.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(previous) = slot.take() {
        previous.end();
        let old_pending = {
            let mut pending = previous.pending.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *pending)
        };
        let old_resent = {
            let mut resent = previous.resent.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *resent)
        };
        {
            let mut resent = session.resent.lock().unwrap_or_else(|e| e.into_inner());
            for (id, cmd) in old_resent {
                resent.insert(id, cmd);
            }
            for cmd in &old_pending {
                if !cmd.once {
                    resent.insert(cmd.id, cmd.clone());
                }
            }
        }
        {
            let mut pending = session.pending.lock().unwrap_or_else(|e| e.into_inner());
            for cmd in old_pending {
                pending.push_back(cmd);
            }
        }
    }
    *slot = Some(session.clone());
}

fn send_handshake<E: NativeExecutor>(
    inner: &NativeInner<E>,
    conn: &Arc<Connection>,
) -> io::Result<()> {
    let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let client = build_client(inner, &state, false);
    let msg = Message {
        msg_type: MESSAGE_CLIENT,
        uuid: state.uuid.clone(),
        client: Some(client),
        version: RON_VERSION.to_owned(),
        ..Message::default()
    };
    conn.send(&msg)
}

fn build_client<E: NativeExecutor>(
    inner: &NativeInner<E>,
    state: &InnerState,
    with_state: bool,
) -> Client {
    let config = &inner.config;
    let mut processes = BTreeMap::new();
    for entry in state.processes.values() {
        processes.insert(
            entry.pid as i64,
            Process { pid: entry.pid as i64, command: entry.command.clone() },
        );
    }
    Client {
        uuid: state.uuid.clone(),
        arch: config.arch.clone(),
        os: config.os.clone(),
        version: config.version.clone(),
        hostname: config.hostname.clone(),
        ips: config.ips.clone(),
        macs: config.macs.clone(),
        capabilities: config.capabilities.clone(),
        sha256: String::new(),
        processes,
        tags: state.tags.clone(),
        responses: if with_state { state.responses.clone() } else { Vec::new() },
        last_command_id: state.last_command_id,
    }
}

fn send_heartbeat<E: NativeExecutor>(
    inner: &NativeInner<E>,
    session: &SessionCtx,
) -> io::Result<()> {
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let sent_count = state.responses.len();
    let client = build_client(inner, &state, true);
    let msg = Message {
        msg_type: MESSAGE_CLIENT,
        uuid: state.uuid.clone(),
        client: Some(client),
        version: RON_VERSION.to_owned(),
        ..Message::default()
    };
    let result = session.conn.send(&msg);
    if result.is_ok() {
        if sent_count > 0 {
            state.responses.drain(..sent_count);
        }
        state.tags.clear();
    }
    result
}

fn heartbeat_loop<E: NativeExecutor + 'static>(
    inner: Arc<NativeInner<E>>,
    session: Arc<SessionCtx>,
) {
    let interval = if inner.config.heartbeat_interval.is_zero() {
        Duration::from_millis(1)
    } else {
        inner.config.heartbeat_interval
    };
    loop {
        if session.ended() {
            break;
        }
        let received = {
            let receiver = session.wake_rx.lock().unwrap_or_else(|e| e.into_inner());
            receiver.recv_timeout(interval)
        };
        match received {
            Ok(()) => {
                let receiver = session.wake_rx.lock().unwrap_or_else(|e| e.into_inner());
                while receiver.try_recv().is_ok() {}
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if session.ended() {
            break;
        }
        let _ = send_heartbeat(&inner, &session);
    }
}

fn mux_loop<R: Read, E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    decoder: &mut GobDecoder<R>,
) -> io::Result<()> {
    loop {
        let msg = match decoder.decode_message() {
            Ok(msg) => msg,
            Err(GobError::Eof) => return Ok(()),
            Err(e) => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string()));
            }
        };
        match msg.msg_type {
            MESSAGE_COMMAND => dispatch_commands(inner, session, msg.commands),
            MESSAGE_FILE => {
                if let Err(e) = handle_server_file(inner, session, msg) {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
            }
            MESSAGE_CLIENT => {
                let adopted = msg
                    .client
                    .as_ref()
                    .map(|client| client.uuid.clone())
                    .filter(|uuid| !uuid.is_empty())
                    .or_else(|| (!msg.uuid.is_empty()).then(|| msg.uuid.clone()));
                if let Some(uuid) = adopted {
                    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.uuid.is_empty() {
                        state.uuid = uuid;
                    }
                }
            }
            MESSAGE_HEARTBEAT => {}
            _ => {}
        }
    }
}

fn handle_server_file<E: NativeExecutor + 'static>(
    _inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    msg: Message,
) -> Result<(), String> {
    if let Some(file) = &msg.file {
        if file.update {
            return Ok(());
        }
    } else if msg.error.is_empty() {
        return Err(String::from("MESSAGE_FILE without a File"));
    } else {
        return Ok(());
    }
    session.push_file(msg)
}

fn kill_only(cmd: &Command) -> bool {
    (cmd.pid != 0 || !cmd.kill_all.is_empty())
        && cmd.command.is_empty()
        && cmd.files_send.is_empty()
        && cmd.files_recv.is_empty()
        && cmd.conn_test.is_none()
}

fn kills_tracked<E: NativeExecutor>(inner: &NativeInner<E>, cmd: &Command) -> bool {
    if cmd.pid == -1 {
        return true;
    }
    let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if cmd.pid > 0 && cmd.pid <= u32::MAX as i64 {
        return state.processes.contains_key(&(cmd.pid as u32));
    }
    if !cmd.kill_all.is_empty() {
        return state
            .processes
            .values()
            .any(|entry| entry.command.join(" ").contains(&cmd.kill_all));
    }
    false
}

fn dispatch_commands<E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    commands: BTreeMap<i64, Command>,
) {
    let copies = session.take_resent_copies(&commands);
    let mut started = false;
    let mut queued = Vec::new();
    for (id, cmd) in commands {
        started = started || !cmd.command.is_empty();
        if copies.contains(&id) {
            continue;
        }
        if kill_only(&cmd) && (!started || kills_tracked(inner, &cmd)) {
            process_command(inner, session, cmd);
        } else {
            queued.push(cmd);
        }
    }
    if !queued.is_empty() {
        let mut pending = session.pending.lock().unwrap_or_else(|e| e.into_inner());
        for cmd in queued {
            pending.push_back(cmd);
        }
        session.ready.notify_all();
    }
}

fn worker_loop<E: NativeExecutor + 'static>(inner: Arc<NativeInner<E>>, session: Arc<SessionCtx>) {
    let _gate = inner.worker_gate.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if session.ended() {
            return;
        }
        let cmd = {
            let mut pending = session.pending.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if session.ended() {
                    return;
                }
                if let Some(cmd) = pending.pop_front() {
                    break cmd;
                }
                let (guard, _) = session
                    .ready
                    .wait_timeout(pending, Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner());
                pending = guard;
            }
        };
        process_command(&inner, &session, cmd);
    }
}

fn fail_response(resp: &mut Response, err: &str) {
    if !resp.stderr.is_empty() {
        resp.stderr.push(b'\n');
    }
    resp.stderr.extend_from_slice(err.as_bytes());
    resp.exit_code = -1;
    resp.record_exit_code = true;
}

fn process_command<E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    cmd: Command,
) {
    let mut resp = Response { id: cmd.id, ..Response::default() };
    let mut failed = false;
    if !cmd.files_send.is_empty() {
        if let Err(err) = recv_files(inner, session, &cmd.files_send) {
            fail_response(&mut resp, &err);
            failed = true;
        }
    }
    if cmd.pid != 0 {
        kill_pid(inner, cmd.pid);
    }
    if !cmd.kill_all.is_empty() {
        kill_all(inner, &cmd.kill_all);
    }
    if let Some(level) = cmd.level {
        let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.log_level = Some(level);
    }
    if !cmd.command.is_empty() && !failed {
        let outcome = run_command(inner, &cmd);
        resp.stdout = outcome.stdout;
        resp.stderr = outcome.stderr;
        resp.exit_code = outcome.code as i64;
        resp.record_exit_code = !cmd.background;
    }
    if let Some(test) = &cmd.conn_test
        && !failed
    {
        let (stdout, stderr) = test_connect(test);
        resp.stdout = stdout;
        resp.stderr = stderr;
    }
    if !cmd.files_recv.is_empty() {
        if let Err(err) = send_files(inner, session, cmd.id, &cmd.files_recv) {
            fail_response(&mut resp, &err);
        }
    }
    inner.append_response(resp);
}

fn kill_pid<E: NativeExecutor>(inner: &NativeInner<E>, pid: i64) {
    let handles: Vec<Arc<Mutex<Box<dyn NativeChild>>>> = {
        let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if pid == -1 {
            state.processes.values().map(|entry| entry.handle.clone()).collect()
        } else if pid > 0 && pid <= u32::MAX as i64 {
            state
                .processes
                .get(&(pid as u32))
                .map(|entry| vec![entry.handle.clone()])
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    };
    for handle in handles {
        let mut child = handle.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
    }
}

fn kill_all<E: NativeExecutor>(inner: &NativeInner<E>, needle: &str) {
    let handles: Vec<Arc<Mutex<Box<dyn NativeChild>>>> = {
        let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .processes
            .values()
            .filter(|entry| entry.command.join(" ").contains(needle))
            .map(|entry| entry.handle.clone())
            .collect()
    };
    for handle in handles {
        let mut child = handle.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
    }
}

fn insert_process<E: NativeExecutor>(
    inner: &NativeInner<E>,
    pid: u32,
    command: Vec<String>,
    handle: Arc<Mutex<Box<dyn NativeChild>>>,
) {
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.processes.insert(pid, TrackedProcess { pid, command, handle });
}

fn remove_process<E: NativeExecutor>(
    inner: &NativeInner<E>,
    pid: u32,
    handle: &Arc<Mutex<Box<dyn NativeChild>>>,
) {
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let remove =
        state.processes.get(&pid).map(|entry| Arc::ptr_eq(&entry.handle, handle)).unwrap_or(false);
    if remove {
        state.processes.remove(&pid);
    }
}

struct RunOutcome {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    code: i32,
}

fn deadline_after_ns(ns: i64) -> Option<Instant> {
    if ns <= 0 {
        return None;
    }
    let now = Instant::now();
    now.checked_add(Duration::from_nanos(ns as u64))
        .or_else(|| now.checked_add(Duration::from_secs(24 * 60 * 60)))
}

fn poll_interval<E: NativeExecutor>(inner: &NativeInner<E>) -> Duration {
    if inner.config.poll_interval.is_zero() {
        Duration::from_millis(1)
    } else {
        inner.config.poll_interval
    }
}

fn spawn_reader(mut reader: Box<dyn Read + Send>) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut truncated = false;
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if out.len() < MAX_OUTPUT_BYTES {
                        let take = (MAX_OUTPUT_BYTES - out.len()).min(n);
                        out.extend_from_slice(&buf[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.to_string().contains("would block") =>
                {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(_) => break,
            }
        }
        (out, truncated)
    })
}

fn join_reader(handle: Option<thread::JoinHandle<(Vec<u8>, bool)>>) -> (Vec<u8>, bool) {
    match handle {
        Some(handle) => handle.join().unwrap_or((Vec::new(), false)),
        None => (Vec::new(), false),
    }
}

fn format_duration_ns(ns: u64) -> String {
    if ns == 0 {
        String::from("0s")
    } else if ns % 1_000_000_000 == 0 {
        format!("{}s", ns / 1_000_000_000)
    } else if ns % 1_000_000 == 0 {
        format!("{}ms", ns / 1_000_000)
    } else if ns % 1_000 == 0 {
        format!("{}µs", ns / 1_000)
    } else {
        format!("{ns}ns")
    }
}

fn run_command<E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    cmd: &Command,
) -> RunOutcome {
    let program = &cmd.command[0];
    let resolved =
        match resolve_program(program, &inner.stage_root, inner.config.search_path.as_deref()) {
            Ok(path) => path,
            Err(err) => {
                return RunOutcome { stdout: Vec::new(), stderr: err.into_bytes(), code: -1 };
            }
        };
    let plan =
        ExecPlan { program: resolved, argv: cmd.command.clone(), background: cmd.background };
    let mut child = match inner.executor.spawn(&plan) {
        Ok(child) => child,
        Err(err) => {
            return RunOutcome {
                stdout: Vec::new(),
                stderr: format!("exec {program} failed: {err}").into_bytes(),
                code: -1,
            };
        }
    };
    let pid = child.pid();
    let stdout_reader = if cmd.background { None } else { child.take_stdout() };
    let stderr_reader = if cmd.background { None } else { child.take_stderr() };
    let handle: Arc<Mutex<Box<dyn NativeChild>>> = Arc::new(Mutex::new(child));
    insert_process(inner, pid, cmd.command.clone(), handle.clone());

    if cmd.background {
        drop(stdout_reader);
        drop(stderr_reader);
        let monitor_inner = inner.clone();
        let monitor_handle = handle.clone();
        let sleep_for = poll_interval(inner);
        let timeout_deadline = deadline_after_ns(cmd.timeout);
        let _ = thread::spawn(move || {
            let mut timed_out = false;
            loop {
                let exited = {
                    let mut child = monitor_handle.lock().unwrap_or_else(|e| e.into_inner());
                    match child.try_wait() {
                        Ok(Some(_)) | Err(_) => true,
                        Ok(None) => false,
                    }
                };
                if exited {
                    remove_process(&monitor_inner, pid, &monitor_handle);
                    break;
                }
                if !timed_out {
                    if let Some(deadline) = timeout_deadline
                        && Instant::now() >= deadline
                    {
                        timed_out = true;
                        let mut child = monitor_handle.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = child.kill();
                    }
                }
                thread::sleep(sleep_for);
            }
        });
        return RunOutcome { stdout: Vec::new(), stderr: Vec::new(), code: 0 };
    }

    let stdout_join = stdout_reader.map(spawn_reader);
    let stderr_join = stderr_reader.map(spawn_reader);
    let deadline = deadline_after_ns(cmd.timeout);
    let sleep_for = poll_interval(inner);
    let mut timed_out = false;
    let mut wait_error: Option<String> = None;
    let mut exit_code: i32;
    loop {
        let waited = {
            let mut child = handle.lock().unwrap_or_else(|e| e.into_inner());
            child.try_wait()
        };
        match waited {
            Ok(Some(code)) => {
                exit_code = code;
                break;
            }
            Ok(None) => {
                if !timed_out {
                    if let Some(deadline) = deadline
                        && Instant::now() >= deadline
                    {
                        timed_out = true;
                        let mut child = handle.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = child.kill();
                    }
                }
                thread::sleep(sleep_for);
            }
            Err(err) => {
                wait_error = Some(format!("wait failed: {err}"));
                let mut child = handle.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                exit_code = -1;
                break;
            }
        }
    }
    remove_process(inner, pid, &handle);

    let (mut stdout, stdout_truncated) = join_reader(stdout_join);
    let (mut stderr, stderr_truncated) = join_reader(stderr_join);
    if stdout_truncated {
        stdout.extend_from_note(MAX_OUTPUT_BYTES);
    }
    if stderr_truncated {
        stderr.extend_from_note(MAX_OUTPUT_BYTES);
    }
    if let Some(err) = wait_error {
        if !stderr.is_empty() {
            stderr.push(b'\n');
        }
        stderr.extend_from_slice(err.as_bytes());
        exit_code = -1;
    } else if timed_out {
        stderr.extend_from_slice(
            format!("command timed out after {}\n", format_duration_ns(cmd.timeout as u64))
                .as_bytes(),
        );
        exit_code = -1;
    }
    RunOutcome { stdout, stderr, code: exit_code }
}

trait ExtendNote {
    fn extend_from_note(&mut self, max: usize);
}

impl ExtendNote for Vec<u8> {
    fn extend_from_note(&mut self, max: usize) {
        self.extend_from_slice(format!("\n[output truncated after {max} bytes]\n").as_bytes());
    }
}

// ---------------------------------------------------------------------------
// File receive (FilesSend) and send (FilesRecv)
// ---------------------------------------------------------------------------

fn partial_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(
        ".partial-{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    dest.with_file_name(name)
}

fn hash_file_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(hasher.finalize_hex())
}

fn recv_files<E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    files: &[String],
) -> Result<(), String> {
    let files_root = inner.stage_root.join("files");
    if let Err(e) = fs::create_dir_all(&files_root) {
        return Err(format!("create {} failed: {e}", files_root.display()));
    }
    for name in files {
        let dest = fs_stage::sanitize_under_root(&files_root, name)
            .ok_or_else(|| format!("unsafe file path: {name}"))?;
        let (size, hash) = match fs::metadata(&dest) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(format!("file {name}: {} is not a regular file", dest.display()));
                }
                let size = meta.len() as i64;
                let hash = hash_file_hex(&dest).map_err(|e| format!("hash file {name}: {e}"))?;
                (size, hash)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (0i64, String::new()),
            Err(e) => return Err(format!("stat file {name}: {e}")),
        };
        {
            let mut queued = session.files.lock().unwrap_or_else(|e| e.into_inner());
            queued.clear();
        }
        let uuid = {
            let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.uuid.clone()
        };
        let request = Message {
            msg_type: MESSAGE_FILE,
            uuid,
            file: Some(RonFile { name: name.clone(), size, hash, ..RonFile::default() }),
            ..Message::default()
        };
        if let Err(e) = session.conn.send(&request) {
            return Err(format!("requesting file {name}: {e}"));
        }
        recv_one_file(inner, session, name, &dest)?;
    }
    Ok(())
}

fn recv_one_file<E: NativeExecutor + 'static>(
    inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    name: &str,
    dest: &Path,
) -> Result<(), String> {
    let mut tmp_path: Option<PathBuf> = None;
    let mut out_file: Option<File> = None;
    let mut current_size: i64 = 0;
    let mut transfer_perm: u32 = 0;
    let outcome: Result<(), String> = (|| loop {
        let deadline = Instant::now() + inner.config.file_idle_timeout;
        let msg = match session.wait_file(deadline) {
            FileWait::Message(msg) => msg,
            FileWait::Timeout => {
                return Err(format!("timed out waiting for file {name}"));
            }
            FileWait::Closed => {
                return Err(format!("connection lost while receiving file {name}"));
            }
        };
        let file = match msg.file.as_ref() {
            Some(file) => file,
            None => {
                if !msg.error.is_empty() {
                    return Err(format!("file {name}: {}", msg.error));
                }
                return Err(format!("file {name}: file message without file"));
            }
        };
        if file.name != name {
            continue;
        }
        if !msg.error.is_empty() {
            return Err(format!("file {name}: {}", msg.error));
        }
        if file.unchanged {
            return Ok(());
        }
        if file.offset < 0 || file.offset != current_size {
            return Err(format!(
                "file {name}: chunk at offset {}, want {current_size}",
                file.offset
            ));
        }
        let data: &[u8] = match file.data.as_deref() {
            Some(data) => data,
            None => &[],
        };
        if file.offset == 0 {
            if let Some(old_tmp) = tmp_path.take() {
                drop(out_file.take());
                let _ = fs::remove_file(old_tmp);
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("file {name}: create {}: {e}", parent.display()))?;
            }
            if fs_stage::sanitize_under_root(&inner.stage_root.join("files"), name).is_none() {
                return Err(format!("unsafe file path: {name}"));
            }
            let tmp = partial_path(dest);
            transfer_perm = file.perm & 0o777;
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            set_open_mode(&mut options, transfer_perm);
            let handle = options
                .open(&tmp)
                .map_err(|e| format!("file {name}: create {}: {e}", tmp.display()))?;
            tmp_path = Some(tmp);
            out_file = Some(handle);
            current_size = 0;
        }
        let handle = match out_file.as_mut() {
            Some(handle) => handle,
            None => {
                return Err(format!(
                    "file {name}: chunk at offset {} without the first chunk",
                    file.offset
                ));
            }
        };
        if !data.is_empty() {
            handle
                .seek(SeekFrom::Start(file.offset as u64))
                .map_err(|e| format!("file {name}: seek failed: {e}"))?;
            handle.write_all(data).map_err(|e| format!("file {name}: write failed: {e}"))?;
        } else if file.offset == 0 {
            // Empty first chunk still starts a zero-length temp file.
            handle
                .seek(SeekFrom::Start(0))
                .map_err(|e| format!("file {name}: seek failed: {e}"))?;
        }
        current_size = current_size
            .checked_add(data.len() as i64)
            .ok_or_else(|| format!("file {name}: size overflow"))?;
        if file.eof {
            drop(out_file.take());
            let Some(tmp) = tmp_path.take() else {
                return Err(format!("file {name}: EOF without temporary file"));
            };
            if let Err(e) = apply_permissions(&tmp, transfer_perm) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("file {name}: set permissions failed: {e}"));
            }
            if let Err(e) = fs::rename(&tmp, dest) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("file {name}: rename failed: {e}"));
            }
            return Ok(());
        }
        if data.is_empty() {
            return Err(format!("file {name}: empty non-final chunk"));
        }
    })();
    if outcome.is_err() {
        drop(out_file.take());
        if let Some(tmp) = tmp_path.take() {
            let _ = fs::remove_file(tmp);
        }
    }
    outcome
}

fn wire_name(filename: &str) -> Option<String> {
    if filename.is_empty() || filename.as_bytes().contains(&0) {
        return None;
    }
    let rest = filename.trim_start_matches('/');
    let mut parts = Vec::new();
    for part in rest.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\\') {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

fn has_glob_meta(segment: &str) -> bool {
    segment.bytes().any(|b| matches!(b, b'*' | b'?' | b'['))
}

fn glob_segment_match(pattern: &str, name: &str) -> Result<bool, String> {
    fn matches(pat: &[u8], name: &[u8]) -> Result<bool, String> {
        if pat.is_empty() {
            return Ok(name.is_empty());
        }
        match pat[0] {
            b'*' => {
                let mut rest = &pat[1..];
                while rest.first() == Some(&b'*') {
                    rest = &rest[1..];
                }
                if rest.is_empty() {
                    return Ok(true);
                }
                for i in 0..=name.len() {
                    if matches(rest, &name[i..])? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            b'?' => {
                if name.is_empty() {
                    Ok(false)
                } else {
                    matches(&pat[1..], &name[1..])
                }
            }
            b'[' => {
                let Some(close) = pat.iter().position(|&b| b == b']') else {
                    return Err(String::from("syntax error in pattern"));
                };
                if close == 1 {
                    return Err(String::from("syntax error in pattern"));
                }
                let class = &pat[1..close];
                if name.is_empty() {
                    return Ok(false);
                }
                let ch = name[0];
                let mut matched = false;
                let mut i = 0;
                let negated = class[0] == b'!' || class[0] == b'^';
                if negated {
                    i = 1;
                }
                while i < class.len() {
                    if i + 2 < class.len() && class[i + 1] == b'-' {
                        if ch >= class[i] && ch <= class[i + 2] {
                            matched = true;
                        }
                        i += 3;
                    } else {
                        if ch == class[i] {
                            matched = true;
                        }
                        i += 1;
                    }
                }
                if matched == negated { Ok(false) } else { matches(&pat[close + 1..], &name[1..]) }
            }
            b'\\' => {
                if pat.len() < 2 || name.is_empty() || pat[1] != name[0] {
                    Ok(false)
                } else {
                    matches(&pat[2..], &name[1..])
                }
            }
            literal => {
                if name.first() == Some(&literal) {
                    matches(&pat[1..], &name[1..])
                } else {
                    Ok(false)
                }
            }
        }
    }
    matches(pattern.as_bytes(), name.as_bytes())
}

fn join_pattern_base(base: &str, component: &str) -> String {
    if base.is_empty() {
        component.to_owned()
    } else if base == "/" {
        format!("/{component}")
    } else {
        format!("{base}/{component}")
    }
}

fn glob_paths(pattern: &str) -> Result<Vec<String>, String> {
    if pattern.is_empty() || pattern.as_bytes().contains(&0) {
        return Err(String::from("invalid glob pattern"));
    }
    let absolute = pattern.starts_with('/');
    let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let mut current: Vec<String> = vec![if absolute { String::from("/") } else { String::new() }];
    for part in parts {
        let mut next = Vec::new();
        if !has_glob_meta(part) {
            for base in &current {
                next.push(join_pattern_base(base, part));
            }
        } else {
            for base in &current {
                let dir = if base.is_empty() { "." } else { base.as_str() };
                let Ok(entries) = fs::read_dir(dir) else {
                    continue;
                };
                let mut names = Vec::new();
                for entry in entries {
                    let Ok(entry) = entry else { continue };
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if glob_segment_match(part, &name)? {
                        names.push(name);
                    }
                }
                names.sort();
                for name in names {
                    next.push(join_pattern_base(base, &name));
                }
            }
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    let mut out: Vec<String> = current
        .into_iter()
        .filter(|path| !path.is_empty() && fs::symlink_metadata(path).is_ok())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

fn send_file_error(session: &SessionCtx, id: i64, name: &str, error: &str) -> Result<(), String> {
    let msg = Message {
        msg_type: MESSAGE_FILE,
        file: Some(RonFile { id, name: name.to_owned(), ..RonFile::default() }),
        error: error.to_owned(),
        ..Message::default()
    };
    session.conn.send(&msg).map_err(|e| format!("send file error message: {e}"))
}

fn read_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn send_files<E: NativeExecutor + 'static>(
    _inner: &Arc<NativeInner<E>>,
    session: &Arc<SessionCtx>,
    id: i64,
    files: &[String],
) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    for pattern in files {
        let names = match glob_paths(pattern) {
            Ok(names) => names,
            Err(err) => {
                let name = wire_name(pattern).unwrap_or_else(|| pattern.clone());
                let _ = send_file_error(session, id, &name, &err);
                errors.push(format!("file {pattern}: {err}"));
                continue;
            }
        };
        if names.is_empty() {
            let err = format!("no such file: {pattern}");
            let name =
                wire_name(pattern).unwrap_or_else(|| pattern.trim_start_matches('/').to_owned());
            let _ = send_file_error(session, id, &name, &err);
            errors.push(err);
            continue;
        }
        for name in names {
            if let Err(err) = send_file(session, id, &name) {
                errors.push(err);
            }
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

fn send_file(session: &SessionCtx, id: i64, filename: &str) -> Result<(), String> {
    let rel = match wire_name(filename) {
        Some(rel) => rel,
        None => {
            let err = format!("invalid file name: {filename}");
            let _ = send_file_error(session, id, filename.trim_start_matches('/'), &err);
            return Err(err);
        }
    };
    let mut file = match File::open(filename) {
        Ok(file) => file,
        Err(e) => {
            let err = format!("open {filename}: {e}");
            let _ = send_file_error(session, id, &rel, &err);
            return Err(format!("file {filename}: {err}"));
        }
    };
    let meta = match file.metadata() {
        Ok(meta) => meta,
        Err(e) => {
            let err = format!("stat {filename}: {e}");
            let _ = send_file_error(session, id, &rel, &err);
            return Err(format!("file {filename}: {err}"));
        }
    };
    if meta.is_dir() {
        let err = String::from("cannot send directory");
        let _ = send_file_error(session, id, &rel, &err);
        return Err(format!("file {filename}: {err}"));
    }
    if !meta.is_file() {
        let err = String::from("not a regular file");
        let _ = send_file_error(session, id, &rel, &err);
        return Err(format!("file {filename}: {err}"));
    }
    let perm = metadata_mode(&meta) & 0o777;
    let size = match i64::try_from(meta.len()) {
        Ok(size) => size,
        Err(_) => {
            let err = String::from("file too large");
            let _ = send_file_error(session, id, &rel, &err);
            return Err(format!("file {filename}: {err}"));
        }
    };
    if size == 0 {
        let msg = Message {
            msg_type: MESSAGE_FILE,
            file: Some(RonFile {
                id,
                name: rel,
                perm,
                data: Some(Vec::new()),
                offset: 0,
                eof: true,
                ..RonFile::default()
            }),
            ..Message::default()
        };
        session.conn.send(&msg).map_err(|e| format!("send file {filename}: {e}"))?;
        return Ok(());
    }
    let mut offset: i64 = 0;
    loop {
        let mut buf = vec![0u8; PART_SIZE];
        let n = match read_chunk(&mut file, &mut buf) {
            Ok(n) => n,
            Err(e) => {
                let err = format!("read {filename}: {e}");
                let _ = send_file_error(session, id, &rel, &err);
                return Err(format!("file {filename}: {err}"));
            }
        };
        if n == 0 {
            let err = format!("unexpected EOF reading {filename}");
            let _ = send_file_error(session, id, &rel, &err);
            return Err(format!("file {filename}: {err}"));
        }
        let chunk_offset = offset;
        offset = offset
            .checked_add(n as i64)
            .ok_or_else(|| format!("file {filename}: offset overflow"))?;
        let eof = offset >= size;
        let msg = Message {
            msg_type: MESSAGE_FILE,
            file: Some(RonFile {
                id,
                name: rel.clone(),
                perm,
                data: Some(buf[..n].to_vec()),
                offset: chunk_offset,
                eof,
                ..RonFile::default()
            }),
            ..Message::default()
        };
        session.conn.send(&msg).map_err(|e| format!("send file {filename}: {e}"))?;
        if eof {
            break;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ConnTest
// ---------------------------------------------------------------------------

fn parse_conn_endpoint(endpoint: &str) -> Result<(String, String), String> {
    if let Some((scheme, rest)) = endpoint.split_once("://") {
        let host = rest.split('/').next().unwrap_or("");
        let scheme = scheme.to_ascii_lowercase();
        if scheme.is_empty() || host.is_empty() {
            return Err(format!("unable to parse test URI {endpoint}"));
        }
        return Ok((scheme, host.to_owned()));
    }
    if let Some((scheme, rest)) = endpoint.split_once('!') {
        let scheme = scheme.to_ascii_lowercase();
        if scheme.is_empty() || rest.is_empty() {
            return Err(format!("unable to parse test URI {endpoint}"));
        }
        return Ok((scheme, rest.to_owned()));
    }
    Err(format!("unable to parse test URI {endpoint}"))
}

fn test_connect(test: &ConnTest) -> (Vec<u8>, Vec<u8>) {
    let (scheme, hostport) = match parse_conn_endpoint(&test.endpoint) {
        Ok(parsed) => parsed,
        Err(err) => return (Vec::new(), err.into_bytes()),
    };
    if scheme != "tcp" && scheme != "udp" {
        return (Vec::new(), format!("unsupported ConnTest scheme {scheme}").into_bytes());
    }
    let addrs: Vec<SocketAddr> = match hostport.to_socket_addrs() {
        Ok(iter) => iter.collect(),
        Err(err) => {
            return (
                Vec::new(),
                format!("unable to parse test URI {}: {err}", test.endpoint).into_bytes(),
            );
        }
    };
    if addrs.is_empty() {
        return (Vec::new(), format!("unable to resolve test endpoint {hostport}").into_bytes());
    }
    let fail = || (format!("{hostport} | fail").into_bytes(), Vec::new());
    let pass = || (format!("{hostport} | pass").into_bytes(), Vec::new());
    if test.wait <= 0 {
        return fail();
    }
    let Some(deadline) = deadline_after_ns(test.wait) else {
        return fail();
    };
    loop {
        let now = Instant::now();
        if now >= deadline {
            return fail();
        }
        let attempt = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(500))
            .max(Duration::from_millis(1));
        for addr in &addrs {
            if scheme == "tcp" {
                if TcpStream::connect_timeout(addr, attempt).is_ok() {
                    return pass();
                }
            } else {
                let bind_addr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                if let Ok(socket) = UdpSocket::bind(bind_addr)
                    && socket.connect(addr).is_ok()
                {
                    let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));
                    if !test.packet.is_empty() && socket.send(&test.packet).is_err() {
                        return fail();
                    }
                    let mut buf = [0u8; 4096];
                    return match socket.recv(&mut buf) {
                        Ok(_) => pass(),
                        Err(_) => fail(),
                    };
                }
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return fail();
        }
        thread::sleep(deadline.saturating_duration_since(now).min(Duration::from_millis(250)));
    }
}
