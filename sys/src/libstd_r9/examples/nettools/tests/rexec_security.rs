//! Regression tests for canonical rexec security and teardown hardening.

mod rexec_fixture;

use std::io::{Cursor, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cpusrv::admission::Service;
use cpusrv::admission::listener::Profile as RexecProfile;
use crypto::key::{Dh25519, X25519};
use factotum::proto::noise_ik::Resident;
use meshsession::segmented::stream::Options;
use nettools::remote::exec::{
    self, RexecChild, RexecCommand, RexecConfig, RexecOs, RxConfig,
};
use nettools::remote::listen;
use rexec_fixture::fake_os::{ChildBehavior, FakeChildShared, FakeOs, OsTrace, OsTraceSnapshot};
use rexec_fixture::*;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn set_marker_env(value: Option<&str>) {
    match value {
        Some(value) => unsafe {
            std::env::set_var(listen::HANDSHAKE_MARKER_ENV, value);
        },
        None => unsafe {
            std::env::remove_var(listen::HANDSHAKE_MARKER_ENV);
        },
    }
}

struct MarkerEnv;

impl MarkerEnv {
    fn set(value: Option<&str>) -> Self {
        set_marker_env(value);
        Self
    }
}

impl Drop for MarkerEnv {
    fn drop(&mut self) {
        set_marker_env(None);
    }
}

fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

struct TeeWriter<W: Write> {
    inner: W,
    capture: Arc<Mutex<Vec<u8>>>,
}

impl<W: Write> Write for TeeWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.capture.lock().unwrap().extend_from_slice(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn snapshot(trace: &Arc<Mutex<OsTrace>>) -> OsTraceSnapshot {
    let trace = trace.lock().unwrap();
    OsTraceSnapshot {
        events: trace.events.clone(),
        newns: trace.newns.clone(),
        nolegacy: trace.nolegacy,
        spawns: trace.spawns.clone(),
        logs: trace.logs.clone(),
        current_user_calls: trace.current_user_calls,
    }
}

fn spawn_server<O: RexecOs + Send + 'static>(
    profile: RexecProfile,
    server: Resident,
    server_io: UnixStream,
    mut os: O,
) -> (std::thread::JoinHandle<Result<i32, String>>, Arc<Mutex<Vec<u8>>>) {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&capture);
    let task = std::thread::spawn(move || {
        let reader = server_io.try_clone().unwrap();
        let interrupt = meshsession::segmented::InterruptHandle::unix(&server_io);
        let writer = TeeWriter { inner: server_io.try_clone().unwrap(), capture: cap };
        let options = Options::timeout(Duration::from_secs(5)).with_interrupt(interrupt.clone());
        with_agent(server, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            exec::rexec_serve_profile_with_shutdown(
                &profile,
                reader,
                writer,
                rpc,
                &options,
                Some(interrupt.clone()),
                &mut os,
            )
        })
    });
    (task, capture)
}

#[allow(clippy::type_complexity)]
fn run_with_os<O: RexecOs + Send + 'static>(
    f: &Fixture,
    args: &[String],
    local_user: &str,
    stdin: Box<dyn Read + Send>,
    os: O,
) -> (Result<i32, String>, Result<i32, String>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let config = RxConfig::parse(args, local_user).unwrap();
    let profile = f.profile(Service::Rexec);
    let server_resident = f.server().unwrap();
    let client_resident = f.client().unwrap();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let (server_task, capture) = spawn_server(profile, server_resident, server_io, os);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let client_result = with_agent(client_resident, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        exec::rx_over_unix(&client_io, rpc, &config, stdin, &mut stdout, &mut stderr)
    });
    let _ = client_io.shutdown(Shutdown::Both);
    let server_result = server_task.join().unwrap();
    let raw = capture.lock().unwrap().clone();
    (server_result, client_result, stdout, stderr, raw)
}

fn rx_args(local_user: &str, profile: &str, command: &[&str]) -> Vec<String> {
    let mut args = vec![
        "-l".to_string(),
        local_user.to_string(),
        "-k".to_string(),
        format!("profile={profile}"),
        "net!127.0.0.1!9".to_string(),
    ];
    args.extend(command.iter().map(|s| s.to_string()));
    args
}

#[allow(clippy::type_complexity)]
fn manual_cmd_run(
    f: &Fixture,
    cmd: &[u8],
    os: FakeOs,
) -> (
    Result<i32, String>,
    Vec<(u8, Vec<u8>)>,
    OsTraceSnapshot,
    Vec<Arc<FakeChildShared>>,
) {
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let client = f.client().unwrap();
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let (task, _capture) = spawn_server(profile, server, server_io, os);
    let session = with_agent(client, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        meshsession::segmented::stream::dial_with(
            &mut client_io,
            rpc,
            "rexec",
            "rexec",
            "glenda",
            &Options::timeout(Duration::from_secs(3)),
        )
    });
    let session = match session {
        Ok(session) => session,
        Err(e) => panic!("manual handshake failed: {e}"),
    };
    let reader = client_io.try_clone().unwrap();
    let writer = client_io.try_clone().unwrap();
    let (mut crd, mut cwr) = session.sealed(reader, writer).split();
    exec::wire::put_one(&mut cwr, exec::wire::CMD, cmd).unwrap();
    cwr.flush().unwrap();
    cwr.close_write().unwrap();
    let mut records = Vec::new();
    loop {
        match exec::wire::get(&mut crd) {
            Ok(Some(record)) => records.push(record),
            Ok(None) | Err(_) => break,
        }
    }
    let server_result = task.join().unwrap();
    (server_result, records, snapshot(&trace), children.lock().unwrap().clone())
}

fn rexec_args_with_dom(f: &Fixture, domain: &str) -> Vec<String> {
    vec![
        format!("dom={domain}"),
        "service=rexec".into(),
        "user=glenda".into(),
        format!("uid={WIDE}"),
        "profile=rexec".into(),
        "rpc=/mnt/factotum/rpc".into(),
        format!("publication={}", f.path.display()),
        format!("receipt={}", f.path.join("current.ack").display()),
        format!("witness={}", "11".repeat(32)),
        format!("node_digest={}", "22".repeat(32)),
        "epoch_floor=1".into(),
    ]
}

#[test]
fn no_l_mismatched_profile_user_rejects_before_dialing() {
    let _lock = lock_env();
    let _env = MarkerEnv::set(None);
    let f = Fixture::new();
    let local = meshsession::local_user();
    let other = if local == "glenda" { "bob" } else { "glenda" };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let argv: Vec<String> = vec![
        "-k".into(),
        format!("profile=rexec user={other}"),
        format!("net!{}!{}", addr.ip(), addr.port()),
        "echo".into(),
    ];
    let mut stdin = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(exec::cmd_rx(&argv, &mut stdin, &mut out, &mut err), 2);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("does not match"), "{err:?}");
    std::thread::sleep(Duration::from_millis(30));
    assert!(listener.accept().is_err(), "mismatched user= must not dial");
    let _ = f;
}

#[test]
fn whitespace_cmd_and_bad_domains_reject_before_marker_newns_spawn() {
    let _lock = lock_env();
    let f = Fixture::new();
    let marker = f.path.join("invalid-cmd-marker");
    let _env = MarkerEnv::set(Some(marker.to_str().unwrap()));

    for cmd in [b"   ".as_slice(), b"\t\n".as_slice(), &[0xff, 0xfe][..]] {
        let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]);
        let (server, records, trace, children) = manual_cmd_run(&f, cmd, os);
        assert!(server.is_err(), "invalid CMD {cmd:?} must fail");
        assert!(!marker.exists(), "marker must not be written before CMD validation");
        assert!(trace.newns.is_empty());
        assert_eq!(trace.nolegacy, 0);
        assert!(trace.spawns.is_empty());
        assert!(children.is_empty());
        assert!(records.iter().all(|(kind, _)| *kind != exec::wire::EXIT));
    }

    for domain in [
        "$dom",
        "lab.$dom",
        "a..b",
        ".a",
        "a.",
        "a..",
        "-a",
        "a-.b",
        "a/b",
        "a_b",
    ] {
        let argv = rexec_args_with_dom(&f, domain);
        assert!(RexecConfig::parse(&argv).is_err(), "domain {domain:?} must be rejected");
        let mut err = Vec::new();
        assert_eq!(exec::cmd_rexexec(&argv, &mut err), 2, "domain {domain:?}");
        assert!(err.is_empty(), "invalid server config must stay silent");
        assert!(!marker.exists(), "domain rejection must happen before marker/effects");
    }
}

#[test]
fn marker_env_empty_unwritable_fails_closed_absent_succeeds() {
    let _lock = lock_env();
    let f = Fixture::new();
    let args = rx_args("glenda", "rexec", &["echo", "hi"]);

    // Absent marker env: direct execution still succeeds.
    let _env = MarkerEnv::set(None);
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0).with_output(b"ok".to_vec(), vec![])]);
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let (server, client, stdout, stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(Cursor::new(Vec::new())), os);
    assert_eq!(server, Ok(0), "{server:?}");
    assert_eq!(client, Ok(0), "{client:?}");
    assert_eq!(stdout, b"ok");
    assert!(stderr.is_empty());
    let trace = snapshot(&trace);
    assert_eq!(trace.newns, ["glenda"]);
    assert_eq!(trace.spawns.len(), 1);
    assert_eq!(children.lock().unwrap().len(), 1);

    // Empty marker env path fails closed before newns/spawn.
    drop(_env);
    let _env = MarkerEnv::set(Some(""));
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]);
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let (server, client, stdout, stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(Cursor::new(Vec::new())), os);
    assert!(server.is_err());
    assert!(server.as_ref().unwrap_err().contains("marker"), "{server:?}");
    assert!(client.is_err());
    assert!(stdout.is_empty() && stderr.is_empty());
    let trace = snapshot(&trace);
    assert!(trace.newns.is_empty());
    assert_eq!(trace.nolegacy, 0);
    assert!(trace.spawns.is_empty());
    assert!(children.lock().unwrap().is_empty());

    // Unwritable marker path (an existing directory) fails closed before effects.
    drop(_env);
    let dir = f.path.join("marker-is-a-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let _env = MarkerEnv::set(Some(dir.to_str().unwrap()));
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]);
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let (server, client, stdout, stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(Cursor::new(Vec::new())), os);
    assert!(server.is_err());
    assert!(client.is_err());
    assert!(stdout.is_empty() && stderr.is_empty());
    let trace = snapshot(&trace);
    assert!(trace.newns.is_empty());
    assert_eq!(trace.nolegacy, 0);
    assert!(trace.spawns.is_empty());
    assert!(children.lock().unwrap().is_empty());
    assert!(dir.is_dir());

    // A valid marker path is written after the valid CMD and execution succeeds.
    drop(_env);
    let marker = f.path.join("marker-ok");
    let _env = MarkerEnv::set(Some(marker.to_str().unwrap()));
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]);
    let trace = Arc::clone(&os.trace);
    let (server, client, _stdout, _stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(Cursor::new(Vec::new())), os);
    assert_eq!(server, Ok(0));
    assert_eq!(client, Ok(0));
    assert_eq!(std::fs::read(&marker).unwrap(), b"1");
    let trace = snapshot(&trace);
    assert_eq!(trace.newns, ["glenda"]);
    assert_eq!(trace.spawns.len(), 1);
}

struct HostRcOs {
    inner: exec::RcRunner,
    dir: String,
}

impl RexecOs for HostRcOs {
    fn current_user(&mut self) -> Result<String, String> {
        Ok("glenda".into())
    }
    fn newns(&mut self, _user: &str) -> Result<(), String> {
        Ok(())
    }
    fn nolegacy(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn spawn(&mut self, spec: &RexecCommand) -> Result<Box<dyn RexecChild>, String> {
        let script = spec.args.get(1).cloned().unwrap_or_default();
        let modified = RexecCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            env: spec.env.clone(),
            dir: self.dir.clone(),
            user: spec.user.clone(),
        };
        self.inner.spawn(&modified)
    }
    fn log(&mut self, line: &str) {
        self.inner.log(line);
    }
    fn interrupt(&self) -> Option<meshsession::segmented::InterruptHandle> {
        self.inner.interrupt()
    }
}

fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[test]
fn process_group_descendant_cleanup_does_not_hang_output_join() {
    let _lock = lock_env();
    let _env = MarkerEnv::set(None);
    let f = Fixture::new();
    let pid_file = f.path.join("grandchild.pid");
    let script = format!("sleep 30 & echo $! > {}; echo started", pid_file.display());
    let args = rx_args("glenda", "rexec", &[script.as_str()]);
    let os = HostRcOs { inner: exec::RcRunner::null(), dir: f.path.display().to_string() };
    let start = Instant::now();
    let (server, client, stdout, _stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(Cursor::new(Vec::new())), os);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "background grandchild holding stdout/stderr hung output join: {elapsed:?}"
    );
    assert_eq!(server, Ok(0), "{server:?}");
    assert_eq!(client, Ok(0), "{client:?}");
    assert!(stdout.windows(7).any(|w| w == b"started"), "stdout: {stdout:?}");
    let deadline = Instant::now() + Duration::from_secs(1);
    let pid = loop {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "grandchild pid file missing");
        std::thread::sleep(Duration::from_millis(5));
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while pid_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(pid), "background grandchild {pid} remained alive after process-group kill");
}

#[derive(Default)]
struct BlockingState {
    released: bool,
}

struct BlockingStdin {
    state: Arc<(Mutex<BlockingState>, Condvar)>,
    unblocked: Arc<AtomicBool>,
}

impl Read for BlockingStdin {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap();
        while !guard.released {
            guard = cv.wait(guard).unwrap();
        }
        self.unblocked.store(true, Ordering::SeqCst);
        Ok(0)
    }
}

fn blocking_stdin() -> (BlockingStdin, Arc<(Mutex<BlockingState>, Condvar)>, Arc<AtomicBool>) {
    let state = Arc::new((Mutex::new(BlockingState::default()), Condvar::new()));
    let unblocked = Arc::new(AtomicBool::new(false));
    (
        BlockingStdin { state: Arc::clone(&state), unblocked: Arc::clone(&unblocked) },
        state,
        unblocked,
    )
}

fn release_stdin(state: &Arc<(Mutex<BlockingState>, Condvar)>) {
    let (lock, cv) = &**state;
    lock.lock().unwrap().released = true;
    cv.notify_all();
}

#[test]
fn blocked_client_stdin_cancels_teardown_without_hanging() {
    let _lock = lock_env();
    let _env = MarkerEnv::set(None);
    let f = Fixture::new();
    let args = rx_args("glenda", "rexec", &["echo", "hi"]);
    let (stdin, state, unblocked) = blocking_stdin();
    let os = FakeOs::new(
        "glenda",
        vec![ChildBehavior::immediate(0).with_output(b"bye".to_vec(), vec![])],
    );
    let start = Instant::now();
    let (server, client, stdout, _stderr, _) =
        run_with_os(&f, &args, "glenda", Box::new(stdin), os);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(4), "blocked stdin hung teardown: {elapsed:?}");
    assert_eq!(server, Ok(0), "{server:?}");
    assert_eq!(client, Ok(0), "{client:?}");
    assert_eq!(stdout, b"bye");
    release_stdin(&state);
    let deadline = Instant::now() + Duration::from_secs(1);
    while !unblocked.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(unblocked.load(Ordering::SeqCst), "blocked stdin reader was not released");
}

fn leaf_ref() -> crypto::identity::CertificateRef {
    credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).leaf().fields.reference
}

#[test]
fn blocked_input_revocation_emits_no_post_teardown_output_or_exit() {
    let _lock = lock_env();
    let _env = MarkerEnv::set(None);
    let mut f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let client = f.client().unwrap();
    let os = FakeOs::new("glenda", vec![ChildBehavior::hold(0)]);
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let (task, capture) = spawn_server(profile, server, server_io, os);
    let session = with_agent(client, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        meshsession::segmented::stream::dial_with(
            &mut client_io,
            rpc,
            "rexec",
            "rexec",
            "glenda",
            &Options::timeout(Duration::from_secs(3)),
        )
    })
    .unwrap();
    let reader = client_io.try_clone().unwrap();
    let writer = client_io.try_clone().unwrap();
    let (mut crd, mut cwr) = session.sealed(reader, writer).split();
    exec::wire::put_one(&mut cwr, exec::wire::CMD, b"sleep 100").unwrap();
    cwr.flush().unwrap();
    // Deliberately do not send STDIN or STDIN_EOF: server input forwarding is
    // blocked reading from the sealed stream when revocation arrives.
    let deadline = Instant::now() + Duration::from_secs(3);
    while children.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let child = children.lock().unwrap()[0].clone();
    let start = Instant::now();
    f.revoke_certs(&[leaf_ref()]);
    let server_result = task.join().unwrap();
    assert!(server_result.is_err());
    assert!(start.elapsed() < Duration::from_secs(3), "blocked input hung revocation");
    assert!(child.killed());
    let mut records = Vec::new();
    loop {
        match exec::wire::get(&mut crd) {
            Ok(Some(record)) => records.push(record),
            Ok(None) | Err(_) => break,
        }
    }
    assert!(
        records.iter().all(|(kind, _)| *kind != exec::wire::EXIT),
        "revocation must not emit EXIT after teardown"
    );
    assert!(records.iter().all(|(kind, _)| !matches!(*kind, exec::wire::STDOUT | exec::wire::STDERR)));
    assert!(trace.lock().unwrap().logs.is_empty());
    let raw = capture.lock().unwrap().clone();
    assert!(!raw.windows(15).any(|w| w == b"session aborted"));
}

