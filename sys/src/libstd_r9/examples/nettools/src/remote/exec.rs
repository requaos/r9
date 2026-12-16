//! `import`, `rx` and `rexexec` — moving a remote file and running a
//! remote command over one TCP conversation.  rx and rexexec authenticate
//! with the mesh ([`NoiseIk`]) and carry the command's streams sealed.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use meshsession::{LiveCrl, MeshSession, Params, Role, RpcLine, handshake_with};
use r9_cmdlib::auth::Identity;

use crate::cli::Args;
use crate::remote::ninep::Client;
use r9_cmdlib::auth::live::{LiveIdentity, call_pair};

/// ndb/common's rexexec port (17007 is exportfs).
pub const REXEXEC_PORT: u16 = 17009;

/// Connect to `net!host!port` (or `host:port`), exportfs's port for a bare host.
pub fn connect(dial: &str) -> Result<TcpStream, String> {
    connect_port(dial, 17007)
}

/// Connect, with `default_port` for a bare host.
pub fn connect_port(dial: &str, default_port: u16) -> Result<TcpStream, String> {
    let (host, port) = if let Some((h, p)) = dial.rsplit_once(':') {
        if !h.contains('!') {
            let port: u16 = p.parse().map_err(|_| format!("bad port: {p}"))?;
            (h.to_string(), port)
        } else {
            crate::addr::parse_dial(dial)?
        }
    } else if dial.contains('!') {
        crate::addr::parse_dial(dial)?
    } else {
        (dial.to_string(), default_port)
    };
    TcpStream::connect((host.as_str(), port)).map_err(|e| format!("connect {dial}: {e}"))
}

/// `import [-o file] net!host!port [path]`: read one remote file.
pub fn cmd_import(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "o") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: import [-o file] net!host!port [path]");
        return 2;
    };
    let path = a.operand(1).unwrap_or("/");
    let stream = match connect(dial) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            return 1;
        }
    };
    let mut client = Client::new(stream);
    let data = match client.read_file("glenda", path, 64 * 1024 * 1024) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(stderr, "import: {path}: {e}");
            return 1;
        }
    };
    let result = match a.value('o') {
        Some(out) => std::fs::write(out, &data).map_err(|e| format!("{out}: {e}")),
        None => stdout.write_all(&data).map_err(|e| e.to_string()),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "import: {e}");
            1
        }
    }
}

/// The groups a rexexec caller's grant must carry: `cpu_access` (0x1),
/// until the domain defines a `rexec` group of its own.
pub const REXEC_GROUPS: u64 = 0x1;
/// The service the mesh hello names.
pub const REXEC_ANAME: &str = "rexexec";

/// How rx and rexexec prove who is on each end of the conversation.
///
/// Mesh-only: the mesh domain authority (MeshCerts + CRL) is the only
/// identity authority, so the one method is [`NoiseIk`], factotum's
/// `proto=noise_ik` (Noise_IKpsk2) in [`meshsession`]'s raw framing.  Plan 9
/// ticket auth (p9any/p9sk1 via authsrv) is legacy and is not offered.
pub trait AuthMethod {
    /// `Err` when this method cannot authenticate anyone now (a stale CRL);
    /// checked before any I/O.
    fn ready(&self) -> Result<(), String>;
    /// The server role: the caller's identity and the session secret.
    fn server(&mut self, call: &mut dyn ReadWrite) -> Result<MeshSession, String>;
    /// The client role, dialing `host`.
    fn client(&mut self, call: &mut dyn ReadWrite, host: &str) -> Result<MeshSession, String>;
    /// The live CRL the session's frames are checked against.
    fn crl(&self) -> Option<Arc<LiveCrl>>;
}

/// A conversation, both ways.
pub trait ReadWrite: Read + Write {}
impl<T: Read + Write + ?Sized> ReadWrite for T {}

/// A reader and a writer as one [`ReadWrite`].
pub struct Pair<'a>(pub &'a mut dyn Read, pub &'a mut dyn Write);

impl Read for Pair<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}

impl Write for Pair<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.1.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.1.flush()
    }
}

/// Opens one factotum rpc conversation.
pub type RpcSource = Box<dyn FnMut() -> Result<Box<dyn RpcLine>, String> + Send>;

/// factotum's `noise_ik` in the raw framing ([`meshsession::raw`]).
pub struct NoiseIk {
    pub dom: String,
    pub rpc: RpcSource,
    /// The domain CRL: no session starts while it is stale.
    pub crl: Option<Arc<LiveCrl>>,
    /// The server: the principal that runs as `owner.1` (`owner=<uid>`).
    pub owner: Option<(u32, String)>,
    /// The client: the name it claims (`rx -l`), or none.
    pub uname: String,
    /// The client: more factotum attributes (`node=` is looked up when absent).
    pub keyspec: String,
    /// The client: the domain tree the server's node is found in.
    pub dom_root: PathBuf,
}

impl NoiseIk {
    /// This process's factotum and the domain's CRL file.
    pub fn live(dom: &str, crl: Option<Arc<LiveCrl>>) -> NoiseIk {
        NoiseIk {
            dom: dom.to_string(),
            rpc: Box::new(|| {
                Ok(Box::new(meshsession::FileRpc::open(meshsession::FACTOTUM_RPC)?)
                    as Box<dyn RpcLine>)
            }),
            crl,
            owner: None,
            uname: String::new(),
            keyspec: String::new(),
            dom_root: meshsession::peers::dom_root(dom),
        }
    }
}

impl AuthMethod for NoiseIk {
    fn ready(&self) -> Result<(), String> {
        match &self.crl {
            Some(crl) => crl.admit_new(),
            None => Err(format!("no domain CRL for {}", self.dom)),
        }
    }

    fn server(&mut self, call: &mut dyn ReadWrite) -> Result<MeshSession, String> {
        let mut p = Params::new(&self.dom, REXEC_ANAME);
        p.required_groups = REXEC_GROUPS;
        p.owner = self.owner.as_ref().map(|(uid, name)| (*uid, name.as_str()));
        p.crl = self.crl.as_deref();
        let rpc = (self.rpc)()?;
        handshake_with(&mut &mut *call, rpc, Role::Server, &p)
    }

    fn client(&mut self, call: &mut dyn ReadWrite, host: &str) -> Result<MeshSession, String> {
        let addrs = meshsession::peers::host_addrs(host);
        let keyspec = meshsession::peers::with_node(&self.keyspec, &self.dom_root, host, &addrs)?;
        let mut p = Params::new(&self.dom, REXEC_ANAME);
        p.uname = &self.uname;
        p.keyspec = &keyspec;
        let rpc = (self.rpc)()?;
        handshake_with(&mut &mut *call, rpc, Role::Client, &p)
    }

    fn crl(&self) -> Option<Arc<LiveCrl>> {
        self.crl.clone()
    }
}

/// The records rx and rexexec exchange inside the sealed stream: a kind
/// byte, a `u32` LE length and the bytes.  rx sends the command, then its
/// standard input and its end; rexexec sends the command's standard output
/// and error as they come, then its exit status.
pub mod wire {
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Mutex};

    pub const CMD: u8 = 1;
    pub const STDIN: u8 = 2;
    pub const STDIN_EOF: u8 = 3;
    pub const STDOUT: u8 = 4;
    pub const STDERR: u8 = 5;
    /// The exit status, `i32` LE.
    pub const EXIT: u8 = 6;
    /// The largest record body.
    pub const MAX: usize = 64 * 1024;

    pub fn put<W: Write + ?Sized>(w: &mut W, kind: u8, data: &[u8]) -> io::Result<()> {
        for chunk in data.chunks(MAX).chain(data.is_empty().then_some(&[][..])) {
            let mut rec = Vec::with_capacity(5 + chunk.len());
            rec.push(kind);
            rec.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            rec.extend_from_slice(chunk);
            w.write_all(&rec)?;
        }
        w.flush()
    }

    /// The next record; `None` at the stream's end.
    pub fn get<R: Read + ?Sized>(r: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
        let mut head = [0u8; 5];
        match r.read(&mut head[..1])? {
            0 => return Ok(None),
            _ => r.read_exact(&mut head[1..])?,
        }
        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > MAX {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "rx record too long"));
        }
        let mut data = vec![0u8; len];
        r.read_exact(&mut data)?;
        Ok(Some((head[0], data)))
    }

    /// One kind of record, written through a shared writer.
    pub struct Out<W> {
        pub w: Arc<Mutex<W>>,
        pub kind: u8,
    }

    impl<W: Write> Write for Out<W> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let mut w = self.w.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            put(&mut *w, self.kind, data)?;
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The remote standard input: `STDIN` records to `STDIN_EOF`.
    pub struct In<R> {
        pub r: R,
        pub buf: Vec<u8>,
        pub at: usize,
        pub done: bool,
    }

    impl<R: Read> Read for In<R> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while self.at == self.buf.len() {
                if self.done {
                    return Ok(0);
                }
                match get(&mut self.r)? {
                    Some((STDIN, data)) => {
                        self.buf = data;
                        self.at = 0;
                    }
                    Some((STDIN_EOF, _)) | None => self.done = true,
                    Some((kind, _)) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("rx record {kind} in the input"),
                        ));
                    }
                }
            }
            let n = out.len().min(self.buf.len() - self.at);
            out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }
}

/// Where a dial goes: `net!host!port`, `net!host`, `host:port` or `host`.
pub fn dial_parts(dial: &str, default_port: u16) -> Result<(String, u16), String> {
    let port_of = |p: &str| p.parse::<u16>().map_err(|_| format!("bad port: {p}"));
    let parts: Vec<&str> = dial.split('!').collect();
    match parts.as_slice() {
        [hp] => match hp.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => Ok((h.to_string(), port_of(p)?)),
            _ => Ok((hp.to_string(), default_port)),
        },
        [_, host] => Ok((host.to_string(), default_port)),
        [_, host, port] => Ok((host.to_string(), port_of(port)?)),
        _ => Err(format!("malformed dial address: {dial}")),
    }
}

/// A dialed conversation's two ends.
pub type Conversation = (Box<dyn Read + Send>, Box<dyn Write + Send>);

/// `rx [-e] [-T] [-r] [-l user] [-k keypattern] net!host command...`: run a
/// command on the mesh, carrying this process's standard streams and the
/// command's exit status.  The domain is `-k dom=` or `$dom`.
pub fn cmd_rx(
    args: &[String],
    _stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let a = match Args::parse(args, "lk") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 2;
        }
    };
    let keyspec = a.value('k').unwrap_or("").to_string();
    let dom = keyspec
        .split_whitespace()
        .find_map(|w| w.strip_prefix("dom="))
        .map(str::to_string)
        .or_else(|| std::env::var("dom").ok());
    let Some(dom) = dom else {
        let _ = writeln!(stderr, "rx: no dom= in -k keypattern (or $dom)");
        return 1;
    };
    let ctl = meshsession::FACTOTUM_RPC.replace("/rpc", "/ctl");
    let crl = LiveCrl::for_domain(&dom, &ctl).map(Arc::new).map_err(|e| {
        let _ = writeln!(stderr, "rx: {e}");
    });
    let mut method = NoiseIk::live(&dom, crl.ok());
    method.keyspec =
        keyspec.split_whitespace().filter(|w| !w.starts_with("dom=")).collect::<Vec<_>>().join(" ");
    method.uname = a.value('l').unwrap_or("").to_string();
    let stdin = match local_stdin() {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 1;
        }
    };
    rx_with(&mut method, args, tcp_dial, stdin, stdout, stderr)
}

/// fd 0 without the process's stdin lock (main holds it).
fn local_stdin() -> Result<Box<dyn Read + Send>, String> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .open(if cfg!(target_os = "r9") { "#d/0" } else { "/dev/fd/0" })
        .map_err(|e| format!("stdin: {e}"))?;
    Ok(Box::new(f))
}

fn tcp_dial(host: &str, port: u16) -> Result<Conversation, String> {
    let s = TcpStream::connect((host, port)).map_err(|e| format!("connect {host}!{port}: {e}"))?;
    let w = s.try_clone().map_err(|e| e.to_string())?;
    Ok((Box::new(s), Box::new(w)))
}

/// `rx` over a given auth method and dialer; an unready method refuses
/// before dialing.  The status is the remote command's.
pub fn rx_with<M: AuthMethod>(
    method: &mut M,
    args: &[String],
    dial: impl FnOnce(&str, u16) -> Result<Conversation, String>,
    stdin: Box<dyn Read + Send>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let a = match Args::parse(args, "lk") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rx: {e}");
            return 2;
        }
    };
    let Some(target) = a.operand(0) else {
        let _ = writeln!(
            stderr,
            "usage: rx [-e] [-T] [-r] [-l user] [-k keypattern] net!host command..."
        );
        return 2;
    };
    let command = a.operands[1..].join(" ");
    if command.is_empty() {
        let _ = writeln!(stderr, "rx: no command");
        return 2;
    }
    let fail = |stderr: &mut dyn Write, e: String| {
        let _ = writeln!(stderr, "rx: {e}");
        1
    };
    if let Err(e) = method.ready() {
        return fail(stderr, e);
    }
    let (host, port) = match dial_parts(target, REXEXEC_PORT) {
        Ok(hp) => hp,
        Err(e) => return fail(stderr, e),
    };
    let (mut r, mut w) = match dial(&host, port) {
        Ok(c) => c,
        Err(e) => return fail(stderr, e),
    };
    let session = match method.client(&mut Pair(&mut r, &mut w), &host) {
        Ok(s) => s,
        Err(e) => return fail(stderr, format!("auth: {e}")),
    };
    let (mut rd, mut wr) = session.sealed(r, w).split();
    if let Err(e) = wire::put(&mut wr, wire::CMD, command.as_bytes()) {
        return fail(stderr, e.to_string());
    }
    std::thread::spawn(move || {
        let mut stdin = stdin;
        let mut buf = vec![0u8; 8192];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if wire::put(&mut wr, wire::STDIN, &buf[..n]).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = wire::put(&mut wr, wire::STDIN_EOF, &[]);
    });
    loop {
        match wire::get(&mut rd) {
            Ok(Some((wire::STDOUT, data))) => {
                let _ = stdout.write_all(&data).and_then(|_| stdout.flush());
            }
            Ok(Some((wire::STDERR, data))) => {
                let _ = stderr.write_all(&data).and_then(|_| stderr.flush());
            }
            Ok(Some((wire::EXIT, data))) if data.len() == 4 => {
                return i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            }
            Ok(Some((kind, _))) => return fail(stderr, format!("unexpected record {kind}")),
            Ok(None) => return fail(stderr, "the connection closed before the exit status".into()),
            Err(e) => return fail(stderr, e.to_string()),
        }
    }
}

/// Runs the command a session carries.
pub trait Runner {
    /// Run `cmd` with these streams; the exit status.
    fn run(
        &mut self,
        cmd: &str,
        stdin: Box<dyn Read + Send>,
        stdout: Box<dyn Write + Send>,
        stderr: Box<dyn Write + Send>,
    ) -> i32;
}

/// Hangs a session up (a revoked caller).
pub type Hangup = Arc<dyn Fn() + Send + Sync>;

/// One rexexec call (rexexec.c's main, mesh-authenticated): refuse before
/// the call is opened while the method is unready (a stale CRL); run the
/// server handshake, which refuses an unauthenticated, ticket (p9any) or
/// anonymous peer, a node certificate, a caller without [`REXEC_GROUPS`]
/// and a revoked one; refuse `none` and a user this process cannot become;
/// then `newns` as the caller and run the command with its I/O through the
/// sealed stream.  A revocation during the call runs `hangup`.
#[allow(clippy::too_many_arguments)]
pub fn rexexec_serve<M, I, R, W>(
    method: &mut M,
    open_call: impl FnOnce() -> Result<(R, W), String>,
    id: &mut I,
    me: &str,
    runner: &mut dyn Runner,
    hangup: Hangup,
    poll: Duration,
    stderr: &mut dyn Write,
) -> i32
where
    M: AuthMethod,
    I: Identity,
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let fail = |stderr: &mut dyn Write, e: String| {
        let _ = writeln!(stderr, "rexexec: {e}");
        1
    };
    if let Err(e) = method.ready() {
        return fail(stderr, e);
    }
    let (mut rd, mut wr) = match open_call() {
        Ok(pair) => pair,
        Err(e) => return fail(stderr, e),
    };
    let session = match method.server(&mut Pair(&mut rd, &mut wr)) {
        Ok(s) => s,
        Err(e) => return fail(stderr, e),
    };
    let user = session.identity.uname.clone();
    if user == "none" {
        return fail(stderr, "rexexec by none disallowed".into());
    }
    // No capability to become another user rides the mesh grant yet.
    if user != me {
        return fail(
            stderr,
            format!("{user}: calls here run as {me}; no capability to become {user}"),
        );
    }
    if let Err(e) = id.newns(&user, None) {
        return fail(stderr, format!("newns {user}: {e}"));
    }
    let crl = method.crl();
    let identity = session.identity.clone();
    let mut sealed = session.sealed(rd, wr);
    let _watch = match &crl {
        Some(c) => {
            sealed = sealed.guarded(meshsession::revocation_guard(Arc::clone(c), &identity));
            Some(meshsession::crl::watch(Arc::clone(c), identity, poll, move || hangup()))
        }
        None => None,
    };
    let (mut srd, swr) = sealed.split();
    let cmd = match wire::get(&mut srd) {
        Ok(Some((wire::CMD, c))) => String::from_utf8_lossy(&c).into_owned(),
        _ => return fail(stderr, "can't read command".into()),
    };
    let out = Arc::new(Mutex::new(swr));
    let stdin = wire::In { r: srd, buf: Vec::new(), at: 0, done: false };
    let status = runner.run(
        &cmd,
        Box::new(stdin),
        Box::new(wire::Out { w: Arc::clone(&out), kind: wire::STDOUT }),
        Box::new(wire::Out { w: Arc::clone(&out), kind: wire::STDERR }),
    );
    let mut w = match out.lock() {
        Ok(w) => w,
        Err(_) => return status,
    };
    let _ = wire::put(&mut *w, wire::EXIT, &status.to_le_bytes()).and_then(|_| w.close_write());
    status
}

/// The domain this factotum serves: its `mesh_id role=server` key's `dom=`.
pub fn server_domain(ctl: &str) -> Option<String> {
    ctl.lines().find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let has = |w: &str| words.contains(&w);
        if !(has("proto=mesh_id") && has("role=server")) {
            return None;
        }
        words.iter().find_map(|w| w.strip_prefix("dom=")).map(str::to_string)
    })
}

/// `rexexec [dom=<d>] [owner=<uid>] [crl=<path>] [netdir]`: run by listen
/// with the call on fds 0 and 1; it never listens itself.  The domain
/// defaults to factotum's `mesh_id role=server` key, the CRL to
/// `/n/dom/<dom>/revoked.roar`.  `owner=` names the one principal whose
/// calls run as this process's user; every other principal is its decimal
/// uid, which this process has no capability to become.
pub fn cmd_rexexec(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rexexec: {e}");
            return 2;
        }
    };
    let opt = |name: &str| {
        a.operands.iter().find_map(|w| w.strip_prefix(name)?.strip_prefix('=')).map(str::to_string)
    };
    let ctl = meshsession::FACTOTUM_RPC.replace("/rpc", "/ctl");
    let ctl_text = std::fs::read_to_string(&ctl).unwrap_or_default();
    let Some(dom) = opt("dom").or_else(|| server_domain(&ctl_text)) else {
        let _ = writeln!(stderr, "rexexec: no dom= and no mesh_id role=server key in {ctl}");
        return 1;
    };
    let crl = meshsession::crl::authority_from_ctl(&ctl_text, &dom)
        .map(|auth| {
            let path = opt("crl").unwrap_or_else(|| meshsession::crl::crl_path(&dom));
            Arc::new(LiveCrl::open(path, &dom, auth))
        })
        .or_else(|| {
            let _ = writeln!(stderr, "rexexec: no mesh_ca key for dom {dom} in {ctl}");
            None
        });
    let me = meshsession::local_user();
    let mut method = NoiseIk::live(&dom, crl);
    if let Some(uid) = opt("owner") {
        match uid.parse() {
            Ok(uid) => method.owner = Some((uid, me.clone())),
            Err(_) => {
                let _ = writeln!(stderr, "rexexec: bad owner uid {uid}");
                return 2;
            }
        }
    }
    let hangup: Hangup = Arc::new(|| {
        let pid = CHILD.load(Ordering::SeqCst);
        if pid != 0 {
            let group = format!("/proc/{pid}/notepg");
            let path = if Path::new(&group).exists() { group } else { format!("/proc/{pid}/note") };
            let _ = std::fs::write(path, b"hangup");
        }
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            eprintln!("rexexec: caller revoked; hanging up");
            std::process::exit(1);
        });
    });
    rexexec_serve(
        &mut method,
        call_pair,
        &mut LiveIdentity,
        &me,
        &mut RcRunner,
        hangup,
        Duration::from_secs(10),
        stderr,
    )
}

/// The running command, for the hangup note.
static CHILD: AtomicU32 = AtomicU32::new(0);

/// `rc -lc cmd`, `service=rx`, its streams through the session.
pub struct RcRunner;

impl Runner for RcRunner {
    fn run(
        &mut self,
        cmd: &str,
        mut stdin: Box<dyn Read + Send>,
        mut stdout: Box<dyn Write + Send>,
        mut stderr: Box<dyn Write + Send>,
    ) -> i32 {
        use std::process::{Command, Stdio};
        let mut child = match Command::new("/bin/rc")
            .arg("-lc")
            .arg(cmd)
            .env("service", "rx")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = writeln!(stderr, "rexexec: can't exec rc: {e}");
                return 1;
            }
        };
        CHILD.store(child.id(), Ordering::SeqCst);
        if let Some(mut cin) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stdin, &mut cin);
            });
        }
        let out = child.stdout.take().map(|mut o| {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut o, &mut stdout);
            })
        });
        let err = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut e, &mut stderr);
            })
        });
        let status = child.wait().map(|s| s.code().unwrap_or(1)).unwrap_or(1);
        for t in [out, err].into_iter().flatten() {
            let _ = t.join();
        }
        status
    }
}

#[cfg(test)]
mod tests;
